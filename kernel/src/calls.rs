//! The calls programs make by message (`docs/KERNEL.md`): who may, and the answer.
use super::*;

/// A held `CALL_NET_WAIT`: the call, its connections, what it waits for (`READY_*`) and its deadline.
pub(crate) struct NetWait { req: proc::CallReq, ids: Vec<u32>, want: u8, until_ms: u64 }

/// A call whose work goes on in steps: the call, the job's number, and the folder the caller was in.
pub(crate) struct JobWait { pub(crate) req: proc::CallReq, pub(crate) job: u32, cwd: String }

/// The answer to a `CALL_NET_WAIT` for these readiness bytes, or None when nothing it wants is ready.
pub(crate) fn net_wait_answer(ids: &[u32], ready: &[u8], want: u8) -> Option<String> {
    use drivers::stack::ipc as ni;
    let mut words = Vec::new();
    for (id, r) in ids.iter().zip(ready) {
        let got = if *r & ni::READY_GONE != 0 { "x" } else {
            match (r & want & ni::READY_READ != 0, r & want & ni::READY_WRITE != 0) { (true, true) => "rw", (true, false) => "r", (false, true) => "w", _ => continue }
        };
        words.push(format!("{}:{}", id, got));
    }
    (!words.is_empty()).then(|| format!("ok {} {}", words.len(), words.join(" ")))
}

pub(crate) fn net_allowed(pid: u32) -> bool { proc::allow_of(pid) & sysabi::ALLOW_NET != 0 }

pub(crate) fn net_err(e: proc::sysabi::Errno, m: &str) -> String { format!("{}{} {}", aurora_gfx::provider::style::ERR, e as i32, m) }

/// What a prompt says of a connection an app asks for.
fn net_detail(host: &str, port: &str) -> String {
    let plain = |t: &str, n: usize| t.chars().filter(|c| c.is_ascii_graphic()).take(n).collect::<String>();
    if host == "*" { format!("take connections on port {}", plain(port, 5)) } else { format!("{} port {}", plain(host, 60), plain(port, 5)) }
}

/// The account the network calls of `printd`, `timed` and `updaterd` run under. They have no other calls: no files, and no person
/// behind them.
fn net_service(uid: u32, pid: u32, id: u8) -> Option<aush::users::Account> {
    let net = matches!(id, sysabi::CALL_NET_OPEN | sysabi::CALL_NET_SEND | sysabi::CALL_NET_RECV | sysabi::CALL_NET_CLOSE | sysabi::CALL_NET_WAIT | sysabi::CALL_NET_SET);
    let name = match uid {
        printport::PRINT_UID if pid == printport::pid() => "print",
        timeport::TIME_UID if pid == timeport::pid() => "time",
        updateport::UPDATE_UID if pid == updateport::pid() => "update",
        _ => return None,
    };
    (net && pid != 0).then(|| aush::users::Account { uid, name: String::from(name), admin: false, pin: String::new(), home: String::from("/"), vault: None })
}

/// `CALL_NET_OPEN`, `CALL_NET_RECV`, `CALL_NET_SET` and `CALL_NET_CLOSE`: (answer line, bytes). App permissions were checked
/// already; the filter and the connection's owner are checked here. `room` is what the caller can take of both.
pub(crate) fn net_call(s: &mut Sess, pid: u32, id: u8, args: &[&str], room: usize) -> (String, Vec<u8>) {
    use proc::sysabi::Errno;
    let a = |i: usize| args.get(i).copied().unwrap_or("");
    if !net_allowed(pid) {
        serial::write_line(&format!("[deny] pid {}: network call {:#04x} outside its system-call filter", pid, id));
        return (net_err(Errno::Perm, "this program's filter has no network calls"), Vec::new());
    }
    let Some(n) = s.host.hw.nic.as_mut() else { return (net_err(Errno::Pipe, "no network adapter"), Vec::new()) };
    let num = |t: &str| t.parse::<u32>().ok();
    match id {
        sysabi::CALL_NET_OPEN => {
            let udp = match a(0) { "tcp" => false, "udp" => true, _ => return (net_err(Errno::Inval, "use tcp or udp"), Vec::new()) };
            let Some(port) = a(2).parse::<u16>().ok().filter(|p| *p != 0) else { return (net_err(Errno::Inval, "bad port"), Vec::new()) };
            if a(1) == "*" {
                return match n.sock_listen(pid, udp, port, s.me.admin) {
                    Ok(sid) => { serial::write_line(&format!("[ ok ] net: pid {} listening on {} port {} (connection {})", pid, a(0), port, sid)); (format!("ok {}", sid), Vec::new()) }
                    Err((e, m)) => (net_err(e, &m), Vec::new()),
                };
            }
            // Asking everyone on the network (multicast DNS) is `printd`'s, to find printers; for any other
            // program the group is a bad address, as every multicast address is.
            if udp && (a(1), port) == ("224.0.0.251", 5353) && pid == printport::pid() {
                return match n.sock_mdns(pid) {
                    Ok(sid) => (format!("ok {}", sid), Vec::new()),
                    Err((e, m)) => (net_err(e, &m), Vec::new()),
                };
            }
            match n.sock_open(pid, udp, a(1), port) {
                Ok((sid, to)) => { serial::write_line(&format!("[ ok ] net: pid {} opened {} {} (connection {})", pid, a(0), to, sid)); (format!("ok {}", sid), Vec::new()) }
                Err((e, m)) => (net_err(e, &m), Vec::new()),
            }
        }
        sysabi::CALL_NET_RECV => {
            let (Some(sid), Some(max)) = (num(a(0)), num(a(1))) else { return (net_err(Errno::Inval, "bad connection id or size"), Vec::new()) };
            // Only what the answer holds is taken from the connection: the rest would be lost. The answer line, or
            // a taken connection's id and far end, need up to `NET_RECV_ROOM`.
            let Some(most) = room.checked_sub(sysabi::NET_RECV_ROOM) else { return (net_err(Errno::TooBig, "the answer buffer is too small"), Vec::new()) };
            let got = n.sock_recv(pid, sid, (max as usize).min(most));
            if let Ok((_, d, _)) = &got { proc::add_io(pid, proc::Io::NetIn, d.len()); }
            match got {
                // A connection taken by a listener: its id and peer are the answer's bytes.
                Ok(("accepted", _, Some(x))) => (format!("ok {} accepted", x.len()), x.into_bytes()),
                Ok((st, d, Some(from))) => (format!("ok {} {} {}", d.len(), st, from), d),
                Ok((st, d, None)) => (format!("ok {} {}", d.len(), st), d),
                Err((e, m)) => (net_err(e, &m), Vec::new()),
            }
        }
        sysabi::CALL_NET_SET => {
            use drivers::stack::ipc as ni;
            let v = || a(2).parse::<u64>().ok();
            let set = match a(1) {
                "finish" if args.len() == 2 => Some((ni::SET_FINISH, 0)),
                "nodelay" => v().filter(|v| *v <= 1).map(|v| (ni::SET_NODELAY, v)),
                "keepalive" => v().filter(|v| *v <= sysabi::NET_KEEPALIVE_MAX_S).map(|v| (ni::SET_KEEPALIVE, v * 1000)),
                "timeout" => v().filter(|v| (1..=sysabi::NET_TIMEOUT_MAX_S).contains(v)).map(|v| (ni::SET_TIMEOUT, v * 1000)),
                _ => None,
            };
            let (Some(sid), Some((option, value))) = (num(a(0)), set) else { return (net_err(Errno::Inval, "usage: id, finish | nodelay 0|1 | keepalive s | timeout s"), Vec::new()) };
            match n.sock_set(pid, sid, option, value) { Ok(()) => (String::from("ok"), Vec::new()), Err((e, m)) => (net_err(e, &m), Vec::new()) }
        }
        _ => {
            let Some(sid) = num(a(0)) else { return (net_err(Errno::Inval, "bad connection id"), Vec::new()) };
            match n.sock_close(pid, sid) { Ok(()) => (String::from("ok"), Vec::new()), Err((e, m)) => (net_err(e, &m), Vec::new()) }
        }
    }
}

/// Serves one `call` from a user process: runs the Aura call with the
/// process's own credentials and sends back the folder/user header + output.
/// Whether the program of `req` may read `path` (`SURF_PLAY`, ABI 1.22; `SURF_PRINT`, 1.36): its path limits, then, for an app,
/// its permissions, as for `CALL_OPEN` to read. No prompt is offered: an app asks for `files.read` there by
/// opening the file itself first.
pub(crate) fn play_allowed(con: &mut Console, req: &proc::CallReq, path: &str) -> Result<(), String> {
    let abs = con.s.abs(path);
    if let Some(v) = proc::veil_of(req.pid) {
        if !v.allows(&abs, apppkg::VEIL_READ) { return Err(String::from("that path is outside this program's limits")); }
    }
    let (app, declared) = proc::app_of(req.pid).unwrap_or_default();
    let (mut effective, blocked) = con.s.app_access(req.uid, &app, declared);
    for (p, m) in con.once.iter() { if *p == req.pid { effective = effective.or(apppkg::Perms(*m)); } }
    let home = con.s.me.home.clone();
    let caller = apppkg::Caller { app: &app, home: &home, declared: apppkg::Perms(declared), effective, blocked };
    let resolve = |p: &str| con.s.abs(p);
    match apppkg::check(&caller, aush::calls::READ, &[path], &resolve) {
        apppkg::Verdict::Allow => Ok(()),
        _ => {
            serial::write_line(&format!("[deny] pid {}: may not have {} played or printed (it cannot read it)", req.pid, abs));
            Err(format!("this program may not read {}", abs))
        }
    }
}

pub(crate) fn serve(con: &mut Console, req: proc::CallReq) -> Vec<Effect> {
    let d = &req.data;
    if d.is_empty() { proc::answer_call(&req, b"\0\x03call: empty request"); return Vec::new(); }
    let id = d[0];
    // Bytes written to an open file are not text: the request is the folder, the file number, then raw bytes.
    if id == sysabi::CALL_FWRITE {
        let mut it = d[1..].splitn(3, |&b| b == 0);
        let (_, fid, bytes) = (it.next(), it.next().unwrap_or(&[]), it.next().unwrap_or(&[]));
        let fid = String::from_utf8_lossy(fid).into_owned();
        // initd, logd and devd write only files they opened, and they can open only their own (see `own_files`).
        let acc = if !own_files(&req).is_empty() { con.s.accounts.iter().find(|a| a.admin) } else { con.s.accounts.iter().find(|a| a.uid == req.uid) };
        let Some(acc) = acc.cloned() else { proc::answer_call(&req, b"\0\x03call: unknown account"); return Vec::new(); };
        let done = con.s.file_write(&mut con.files, req.pid, &fid, bytes);
        if done.is_ok() { proc::add_io(req.pid, proc::Io::FileWrite, bytes.len()); }
        let line = done.unwrap_or_else(|e| e);
        let body = format!("{}\n{}\n{}\n{}\0{}\n", con.s.cwd, acc.name, acc.home, if acc.admin { 1 } else { 0 }, line);
        proc::answer_call(&req, body.as_bytes());
        return Vec::new();
    }
    // Bytes sent on a network connection are not text either: the folder, the connection id, then raw bytes.
    if id == sysabi::CALL_NET_SEND {
        let mut it = d[1..].splitn(3, |&b| b == 0);
        let (_, sid, bytes) = (it.next(), it.next().unwrap_or(&[]), it.next().unwrap_or(&[]));
        let Some(acc) = con.s.accounts.iter().find(|a| a.uid == req.uid).cloned().or_else(|| net_service(req.uid, req.pid, id)) else { proc::answer_call(&req, b"\0\x03call: unknown account"); return Vec::new(); };
        let sid = core::str::from_utf8(sid).ok().and_then(|t| t.parse::<u32>().ok());
        let line = match (net_allowed(req.pid), sid, con.s.host.hw.nic.as_mut()) {
            (false, _, _) => net_err(proc::sysabi::Errno::Perm, "this program's filter has no network calls"),
            (_, None, _) => net_err(proc::sysabi::Errno::Inval, "bad connection id"),
            (_, _, None) => net_err(proc::sysabi::Errno::Pipe, "no network adapter"),
            (true, Some(sid), Some(n)) => match n.sock_send(req.pid, sid, bytes) { Ok(k) => { proc::add_io(req.pid, proc::Io::NetOut, k); format!("ok {}", k) } Err((e, m)) => net_err(e, &m) },
        };
        let body = format!("{}\n{}\n{}\n{}\0{}\n", con.s.cwd, acc.name, acc.home, if acc.admin { 1 } else { 0 }, line);
        proc::answer_call(&req, body.as_bytes());
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&d[1..]).into_owned();
    let mut parts = text.split('\0');
    let cwd = String::from(parts.next().unwrap_or(""));
    let args: Vec<&str> = parts.collect();
    // The service account has no person behind it: initd alone may read the unit folder (its units on disk),
    // with an administrator's rights for those reads.
    let unit_read = req.uid == proc::SERVICE_UID && req.pid == proc::init_pid() && match id {
        sysabi::CALL_LIST => unit_path(&args),
        sysabi::CALL_OPEN => unit_path(&args) && args.get(1).copied() == Some("r"),
        // Only its own open files, and it can only have opened what it may.
        sysabi::CALL_FREAD | sysabi::CALL_CLOSE => true,
        _ => false,
    };
    // logd, the owner of the services log, alike: that file and the older one, and its own open files; devd
    // its display choices, initd the times of its jobs.
    let logd_file = !own_files(&req).is_empty() && match id {
        sysabi::CALL_OPEN => args.first().is_some_and(|p| own_files(&req).contains(p)) && matches!(args.get(1).copied(), Some("r" | "w" | "a")),
        sysabi::CALL_FREAD | sysabi::CALL_CLOSE => true,
        _ => false,
    };
    let acc = if unit_read || logd_file { con.s.accounts.iter().find(|a| a.admin) } else { con.s.accounts.iter().find(|a| a.uid == req.uid) };
    // The network calls of printd, timed and updaterd run under their own accounts, which have no other calls.
    let Some(acc) = acc.cloned().or_else(|| net_service(req.uid, req.pid, id)) else {
        // Before setup there is no administrator, and nothing on disk to read.
        if unit_read { proc::answer_call(&req, format!("\0\x03{} {}: no such folder\n", proc::sysabi::Errno::NoEnt as i32, UNIT_DIR).as_bytes()); return Vec::new(); }
        proc::answer_call(&req, b"\0\x03call: unknown account"); return Vec::new();
    };
    // Only the shell at the screen speaks for the person there, so that who and where they are stays as it leaves it
    // (`become`, `go`). The shells of sessions in the background work on (a long `sum`), but as any other program.
    let front = req.pid == con.shell && req.token == 0;
    let is_shell = front || (con.parked_shells.iter().any(|p| p.shell == req.pid) && req.token == 0);
    if id == sysabi::CALL_ELEVATE {
        if req.token != 0 { proc::answer_call(&req, b"\0\x03call: elevation cannot be asked asynchronously"); return Vec::new(); }
        let reason = String::from(args.first().copied().unwrap_or(""));
        con.ask_elevation(req, &reason, is_shell);
        return Vec::new();
    }
    let saved = (con.s.me.clone(), con.s.cwd.clone());
    con.s.me = acc;
    if front && con.fresh_cwd { con.fresh_cwd = false; con.s.cwd = con.s.me.home.clone(); }
    else if !cwd.is_empty() { con.s.cwd = cwd; }
    let mut deny = None;
    let unlocking = id == sysabi::CALL_FLOCK && args.get(1) == Some(&"un");
    // The microphone, the loudness and the keyboard are for who is at the screen.
    if matches!(id, aush::calls::RECORD | aush::calls::VOLUME | aush::calls::KEYBOARD) && !args.is_empty() {
        let real = proc::ids_of(req.pid).map_or(req.uid, |i| i.0);
        if real != saved.0.uid && (real != 0 || id == aush::calls::RECORD) { deny = Some(String::from("only for who is at the screen")); }
    }
    if is_shell && !front && id == aush::calls::BECOME { deny = Some(String::from("only at the screen")); }
    // Path limits (unveil, or an app's sandbox) come first: what lies outside them is not offered for a prompt.
    if deny.is_none() {
        if let Some(v) = proc::veil_of(req.pid) {
            let resolve = |p: &str| con.s.abs(p);
            let ok = match id {
                sysabi::CALL_UNWATCH | sysabi::CALL_FREAD | sysabi::CALL_CLOSE => true,
                sysabi::CALL_FLOCK if unlocking => true,
                sysabi::CALL_FLOCK | sysabi::CALL_WATCH => v.allows(&resolve(args.first().copied().unwrap_or(".")), apppkg::VEIL_READ),
                sysabi::CALL_OPEN | sysabi::CALL_LIST | sysabi::CALL_STAT => v.allows_call(checked_as(id, &args), &args[..args.len().min(1)], &resolve),
                _ => v.allows_call(id, &args, &resolve),
            };
            if !ok {
                serial::write_line(&format!("[deny] pid {}: call {:#04x} reaches a path outside its limits", req.pid, id));
                deny = Some(String::from("that path is outside this program's limits"));
            }
        }
    }
    // So are hosts outside its manifest's list. The shell's `net` call names them in its own ways, so it goes too.
    if deny.is_none() && (id == sysabi::CALL_NET_OPEN || id == aush::calls::NET) {
        let lists = proc::reach_of(req.pid);
        let (host, port) = (args.get(1).copied().unwrap_or(""), args.get(2).and_then(|p| p.parse::<u16>().ok()).unwrap_or(0));
        if !lists.is_empty() && (id == aush::calls::NET || !lists.iter().all(|l| apppkg::reach::admits(l, host, port))) {
            let what: String = if id == aush::calls::NET { String::from("the `net` call") } else if host == "*" { format!("listening on port {}", port) }
                else { format!("{} port {}", host.chars().take(80).filter(|c| !c.is_control()).collect::<String>(), port) };
            serial::write_line(&format!("[deny] pid {}: {} is outside the hosts its package names", req.pid, what));
            deny = Some(format!("{} is outside the hosts this app's package names", what));
        }
    }
    // initd reading its units is checked by `unit_read` above, not as an app, and logd's services log by `logd_file`. agentd, the per-user service
    // manager (a system program, never an app package), may read the person's own ~/Library/LaunchAgents and keep the times of their jobs.
    let agent_read = !is_shell && !proc::is_app(req.pid) && proc::app_of(req.pid).is_some_and(|(n, _)| n == "agentd") && {
        let dir = format!("{}/Library/LaunchAgents", con.s.me.home);
        let times = format!("{}/{}", con.s.me.home, AGENTD_TIMERS);
        match id {
            sysabi::CALL_OPEN if args.first().is_some_and(|p| *p == times) => matches!(args.get(1).copied(), Some("r" | "w")),
            sysabi::CALL_LIST => unit_path_in(&args, &dir),
            sysabi::CALL_OPEN => unit_path_in(&args, &dir) && args.get(1).copied() == Some("r"),
            sysabi::CALL_FREAD | sysabi::CALL_CLOSE => true,
            _ => false,
        }
    };
    // The network calls of printd, timed and updaterd are the system's, granted by their sandbox (ALLOW_NET), not an app's permission.
    let service_net = net_service(req.uid, req.pid, id).is_some();
    if !is_shell && !unit_read && !logd_file && !agent_read && !service_net && deny.is_none() {
        let (app, declared) = proc::app_of(req.pid).unwrap_or_default();
        let (mut effective, blocked) = con.s.app_access(req.uid, &app, declared);
        for (p, m) in con.once.iter() { if *p == req.pid { effective = effective.or(apppkg::Perms(*m)); } }
        let home = con.s.me.home.clone();
        let caller = apppkg::Caller { app: &app, home: &home, declared: apppkg::Perms(declared), effective, blocked };
        let resolve = |p: &str| con.s.abs(p);
        // Locks and watches need what reading the file needs; ending a watch needs nothing.
        let verdict = match id {
            sysabi::CALL_UNWATCH | sysabi::CALL_FREAD | sysabi::CALL_CLOSE => apppkg::Verdict::Allow,
            sysabi::CALL_FLOCK if unlocking => apppkg::Verdict::Allow,
            sysabi::CALL_FLOCK | sysabi::CALL_WATCH => apppkg::check(&caller, aush::calls::READ, &args[..args.len().min(1)], &resolve),
            sysabi::CALL_OPEN | sysabi::CALL_LIST | sysabi::CALL_STAT => apppkg::check(&caller, checked_as(id, &args), &args[..args.len().min(1)], &resolve),
            _ => apppkg::check(&caller, id, &args, &resolve),
        };
        // A file dropped on the program's window (ABI 1.23) may be read once, whatever its permissions say:
        // opening it for reading uses the grant up; a stat of it does not.
        let reads = matches!(id, sysabi::CALL_STAT) || (id == sysabi::CALL_OPEN && open_as(&args) == aush::calls::READ) || id == aush::calls::READ;
        let verdict = if verdict != apppkg::Verdict::Allow && reads && args.len() >= 1
            && surface::drop_grant(req.pid, &con.s.abs(args[0]), id != sysabi::CALL_STAT) {
            serial::write_line(&format!("[ ok ] app {} pid {}: reads {} (dropped on its window, once)", app, req.pid, con.s.abs(args[0])));
            apppkg::Verdict::Allow
        } else { verdict };
        if verdict == apppkg::Verdict::Allow && !app.is_empty() && !unlocking {
            // A program's own data folders are made on first use, as the user (the folders above them included).
            let paths: Vec<String> = args.iter().map(|a| con.s.abs(a)).collect();
            for top in [apppkg::support_dir(&home, &app), apppkg::prefs_dir(&home, &app)] {
                if !paths.iter().any(|p| *p == top || p.starts_with(&format!("{}/", top))) { continue; }
                let cred = Cred { uid: con.s.me.uid, admin: false };
                let (parent, _) = top.rsplit_once('/').unwrap_or((&top, ""));
                for d in [format!("{}/Library", home), String::from(parent), top.clone()] {
                    if con.s.fs.stat(&cred, &d).is_err() && con.s.fs.make_dir(&cred, &d).is_ok() { serial::write_line(&format!("[ ok ] app {}: made {}", app, d)); }
                }
            }
        }
        deny = match verdict {
            apppkg::Verdict::Allow => None,
            apppkg::Verdict::NeedsPermission(p) => {
                let declined = con.refused.iter().any(|(pid, m)| *pid == req.pid && *m == p.0);
                // Ask the person at the screen. Only the signed-in user's own apps can ask, and only once per process and permission.
                // A watch asks nobody: it is something beside what a program was started for.
                if !declined && id != sysabi::CALL_WATCH && req.uid == saved.0.uid && saved.0.uid != 65534 {
                    // What exactly: the first path the call names, else the call; and the program, if it is not the app itself.
                    let mut detail = if apppkg::file_args(id) > 0 && !args.is_empty() { aurora_gfx::text::plain(&con.s.abs(args[0]), 72) }
                        else if id == sysabi::CALL_NET_OPEN && args.len() >= 3 { net_detail(args[1], args[2]) }
                        else { aush::calls::def(id).map(|d| format!("`{}`", d.name)).unwrap_or_default() };
                    if let Some(prog) = proc::name_of(req.pid).filter(|n| *n != app) {
                        if !detail.is_empty() { detail.push_str(", "); }
                        detail.push_str(&format!("asked by {}, which it started", aurora_gfx::text::plain(&prog, 32)));
                    }
                    serial::write_line(&format!("[ ok ] prompt: {} asks to {} (pid {}; {})", app, p.describe(), req.pid, detail));
                    con.pending.push_back(Pending { req, perm: p, app, at: arch::idt::TICKS.load(Ordering::Relaxed) * 10, detail });
                    con.s.me = saved.0; con.s.cwd = saved.1;
                    return Vec::new();
                }
                serial::write_line(&format!("[deny] app {} pid {}: call {:#04x} needs {}", app, req.pid, id, p.name()));
                Some(if declined { format!("app {} was refused {}; run it again to be asked", app, p.name()) } else { format!("app {} needs {}; the user can allow it with `permit {} {}`", app, p.name(), app, p.name()) })
            }
            apppkg::Verdict::Blocked(p) => { serial::write_line(&format!("[deny] app {} pid {}: call {:#04x} blocked by system policy: {}", app, req.pid, id, p.name())); Some(format!("app {} is blocked from using {} by the administrator", app, p.name())) }
            apppkg::Verdict::Forbidden => { serial::write_line(&format!("[deny] app {} pid {}: call {:#04x} is not available to apps", app, req.pid, id)); Some(format!("app {} may not make call {:#04x}", app, id)) }
            apppkg::Verdict::ProtectedPath => { serial::write_line(&format!("[deny] app {} pid {}: call {:#04x} touches a protected folder", app, req.pid, id)); Some(format!("app {} may not touch system folders or other apps' data", app)) }
        };
        if deny.is_some() { APP_DENIALS.fetch_add(1, Ordering::Relaxed); }
    }
    if let Some(m) = &deny {
        let prog = proc::app_of(req.pid).map(|x| x.0).unwrap_or_default();
        con.s.audit_denial(None, &format!("{} (pid {}) call {:#04x} refused: {}", prog, req.pid, id, m));
    }
    // Another process's exclusive lock refuses changes to the file through the file service.
    if deny.is_none() {
        use aush::calls as k;
        let targets: &[&str] = match id {
            k::PUT | k::ADD | k::DROP | k::NEW | k::SHARE | k::SEAL | k::ALLOW | k::SHRED => &args[..args.len().min(1)],
            k::OWNER | k::LABEL if args.len() >= 2 => &args[..1],
            k::TAG if args.len() >= 3 => &args[..1],
            sysabi::CALL_OPEN if open_as(&args) == k::PUT => &args[..args.len().min(1)],
            k::MOVE => &args[..args.len().min(2)],
            k::DUP => args.get(1..2).unwrap_or(&[]),
            _ => &[],
        };
        // These administrative operations can change many inodes or
        // metadata across a volume, not just a named file.
        if con.s.me.admin && ((id == k::CHECK && args.first() == Some(&"repair"))
            || (id == k::DISK && args.first() == Some(&"upgrade"))) {
            if let Some(holder) = con.locks.write_tree_blocked("/", req.pid) {
                deny = Some(format!("a file is locked by process {}", holder));
            }
        }
        // Salvage changes one native file; restore can create and modify
        // an entire native tree, even during the synchronous first slice.
        if id == k::CHECK && args.first() == Some(&"salvage") {
            if let Some(p) = args.get(1).map(|p| con.s.abs(p)) {
                if let Some(holder) = con.locks.write_blocked(&p, req.pid) { deny = Some(format!("{} is locked by process {}", p, holder)); }
            }
        }
        if id == k::BACKUP {
            if let Some(p) = con.s.restore_lock_scope(&args) {
                if let Some(holder) = con.locks.write_tree_blocked(&p, req.pid) { deny = Some(format!("{} is locked by process {}", p, holder)); }
            }
        }
        for (i, a) in targets.iter().enumerate() {
            let p = con.s.abs(a);
            // The first slice runs synchronously, and a same-volume move may
            // rename a whole tree immediately. Check the named path and the
            // subtree at the effective destination if it is inside a folder.
            let mut holder = con.locks.write_blocked(&p, req.pid);
            if holder.is_none() && matches!(id, k::MOVE | k::DUP | k::DROP | k::OWNER | k::LABEL | k::SHARE | k::SEAL | k::ALLOW) {
                let mut tree = p.clone();
                let destination = id == k::DUP || (id == k::MOVE && i == 1);
                let c = con.s.cred();
                if destination && con.s.fs.stat(&c, &p).is_ok_and(|st| st.kind == aurafs::NodeKind::Dir) {
                    tree = aurafs::normalize(&p, &aurafs::split(&con.s.abs(args[0])).1);
                }
                holder = con.locks.write_tree_blocked(&tree, req.pid);
            }
            if let Some(holder) = holder { deny = Some(format!("{} is locked by process {}", p, holder)); }
        }
        if deny.is_none() && id == k::RECORD {
            if let Some(p) = args.first().map(|p| con.s.abs(p)) {
                deny = recording_blocked(con, &p);
            }
        }
        if deny.is_none() && id == k::BACKUP && con.s.cred().admin {
            deny = con.s.backup_write_blocked(&args, &mut |p| con.locks.write_blocked(p, req.pid).map(|h| format!("{} is locked by process {}", p, h)));
        }
    }
    // A program's own log (`applog <text>`): the kernel names the log after the calling app, so an app cannot
    // write another's. `show` and `list` go on as ordinary calls (reading ~/Library needs files.read).
    if deny.is_none() && id == aush::calls::APPLOG && !args.is_empty() && !matches!(args[0], "show" | "list") {
        let app = proc::app_of(req.pid).map(|a| a.0).unwrap_or_default();
        let words = if args[0] == "line" { &args[1..] } else { &args[..] };
        let done = if is_shell { Ok(()) } else { con.s.log_flow(&con.files, req.pid, &app) }.and_then(|_| {
            let locks = &con.locks;
            con.s.applog_append_checked(&app, req.pid, &words.join(" "), &mut |p| {
                locks.write_tree_blocked(p, req.pid).map_or(Ok(()), |h| Err(format!("{} is locked by process {}", p, h)))
            })
        });
        let line = match done {
            Ok(()) if is_shell => String::from("applog: logged"),
            Ok(()) => String::from("ok"),
            Err(e) if is_shell => format!("{}applog: {}", aurora_gfx::provider::style::ERR, e),
            Err(e) => net_err(proc::sysabi::Errno::Inval, &e),
        };
        con.answer_later(&req, &line);
        if !front { con.s.me = saved.0; con.s.cwd = saved.1; }
        return Vec::new();
    }
    // Waiting for connections (ABI 1.24): answered now when one is ready, else held (`net_waits_step`).
    if deny.is_none() && id == sysabi::CALL_NET_WAIT {
        use drivers::stack::ipc as ni;
        let ms = args.first().and_then(|m| m.parse::<u32>().ok()).filter(|m| *m <= sysabi::NET_WAIT_MAX_MS);
        let want = match args.get(1).copied() { Some("r") => Some(ni::READY_READ), Some("w") => Some(ni::READY_WRITE), Some("rw") => Some(ni::READY_READ | ni::READY_WRITE), _ => None };
        let ids: Option<Vec<u32>> = args.get(2..).unwrap_or(&[]).iter().map(|t| t.parse::<u32>().ok()).collect();
        let (Some(ms), Some(want), Some(ids)) = (ms, want, ids.filter(|v| !v.is_empty() && v.len() <= sysabi::NET_OPEN_MAX)) else {
            con.answer_later(&req, &net_err(proc::sysabi::Errno::Inval, "usage: ms (at most 60000), r|w|rw, then 1 to 8 connection ids"));
            if !front { con.s.me = saved.0; con.s.cwd = saved.1; }
            return Vec::new();
        };
        let ready = if !net_allowed(req.pid) { Err((proc::sysabi::Errno::Perm, String::from("this program's filter has no network calls"))) }
            else { match con.s.host.hw.nic.as_mut() { None => Err((proc::sysabi::Errno::Pipe, String::from("no network adapter"))), Some(n) => n.sock_poll(req.pid, &ids).map_err(|e| (proc::sysabi::Errno::Pipe, e)) } };
        match ready {
            Err((e, m)) => con.answer_later(&req, &net_err(e, &m)),
            Ok(r) => match net_wait_answer(&ids, &r, want) {
                Some(line) => con.answer_later(&req, &line),
                None if ms == 0 => con.answer_later(&req, "ok 0"),
                None => {
                    let until_ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10 + ms as u64;
                    proc::now_waits(&req);
                    con.net_waits.push(NetWait { req, ids, want, until_ms });
                }
            },
        }
        if !front { con.s.me = saved.0; con.s.cwd = saved.1; }
        return Vec::new();
    }
    let file_call = matches!(id, sysabi::CALL_FLOCK | sysabi::CALL_WATCH | sysabi::CALL_UNWATCH | sysabi::CALL_OPEN | sysabi::CALL_FREAD | sysabi::CALL_CLOSE | sysabi::CALL_LIST | sysabi::CALL_STAT
        | sysabi::CALL_NET_OPEN | sysabi::CALL_NET_RECV | sysabi::CALL_NET_SET | sysabi::CALL_NET_CLOSE);
    // Network connections (ABI 1.16): the answer line, and for a receive the raw bytes after it.
    if deny.is_none() && matches!(id, sysabi::CALL_NET_OPEN | sysabi::CALL_NET_RECV | sysabi::CALL_NET_SET | sysabi::CALL_NET_CLOSE) {
        let mut body = format!("{}\n{}\n{}\n{}\0", con.s.cwd, con.s.me.name, con.s.me.home, if con.s.me.admin { 1 } else { 0 }).into_bytes();
        let room = proc::answer_room(&req).saturating_sub(body.len());
        let (line, bytes) = net_call(&mut con.s, req.pid, id, &args, room);
        body.extend_from_slice(line.as_bytes()); body.push(b'\n');
        body.extend_from_slice(&bytes);
        proc::answer_call(&req, &body);
        if !front { con.s.me = saved.0; con.s.cwd = saved.1; }
        return Vec::new();
    }
    // Byte-stream files: the answer line, and for a read the raw bytes after it.
    if deny.is_none() && matches!(id, sysabi::CALL_OPEN | sysabi::CALL_FREAD | sysabi::CALL_CLOSE | sysabi::CALL_LIST | sysabi::CALL_STAT) {
        let a = |i: usize| args.get(i).copied().unwrap_or("");
        let (line, bytes) = match id {
            sysabi::CALL_OPEN => (con.s.file_open(&mut con.files, req.pid, a(0), a(1)).unwrap_or_else(|e| e), Vec::new()),
            sysabi::CALL_FREAD => {
                let got = con.s.file_read(&mut con.files, req.pid, a(0), a(1), a(2)).unwrap_or_else(|e| (e, Vec::new()));
                proc::add_io(req.pid, proc::Io::FileRead, got.1.len());
                got
            }
            sysabi::CALL_LIST => con.s.file_list(a(0)).unwrap_or_else(|e| (e, Vec::new())),
            sysabi::CALL_STAT => con.s.file_stat(a(0)).unwrap_or_else(|e| (e, Vec::new())),
            _ => {
                // Another process's exclusive lock still refuses the store.
                let path = con.files.open.iter().find(|o| o.pid == req.pid && a(0).parse() == Ok(o.id) && o.write.is_some()).map(|o| o.path.clone());
                match path.filter(|_| a(1) != "drop").and_then(|p| con.locks.write_blocked(&p, req.pid).map(|h| (p, h))) {
                    Some((p, h)) => (format!("{}{} {} is locked by process {}", aurora_gfx::provider::style::ERR, proc::sysabi::Errno::Again as i32, p, h), Vec::new()),
                    None => (con.s.file_close(&mut con.files, req.pid, a(0), a(1) == "drop").unwrap_or_else(|e| e), Vec::new()),
                }
            }
        };
        let mut body = format!("{}\n{}\n{}\n{}\0{}\n", con.s.cwd, con.s.me.name, con.s.me.home, if con.s.me.admin { 1 } else { 0 }, line).into_bytes();
        body.extend_from_slice(&bytes);
        proc::answer_call(&req, &body);
        if !front { con.s.me = saved.0; con.s.cwd = saved.1; }
        return Vec::new();
    }
    let r = if let Some(m) = deny {
            // Lock and watch answers start with the errno number.
            let code = if file_call { format!("{} ", proc::sysabi::Errno::Acces as i32) } else { String::new() };
            Run { lines: alloc::vec![format!("{}{}call: {}", aurora_gfx::provider::style::ERR, code, m)], ..Run::default() }
        }
        else if matches!(id, sysabi::CALL_FLOCK | sysabi::CALL_WATCH | sysabi::CALL_UNWATCH) {
            match file_service(con, &req, id, &args) {
                Some(line) => Run { lines: alloc::vec![line], ..Run::default() },
                // A lock that has to wait: the caller stays in its call until it is granted or times out.
                None => { con.s.me = saved.0; con.s.cwd = saved.1; return Vec::new(); }
            }
        }
        else if id == 0xFF { Run::default() }
        else if let Err(why) = con.s.call_flow(&mut con.files, req.pid, id, &args, is_shell) {
            Run { lines: alloc::vec![format!("{}call: {}", aurora_gfx::provider::style::ERR, why)], ..Run::default() }
        }
        else {
            let before = con.s.host.jobs.last().copied();
            let r = con.s.call(id, &args);
            // Ctrl+C came before the line was here: what it starts ends at once.
            if is_shell && con.stop_line == req.pid {
                if let Some(job) = r.later { con.s.job_stop(job); serial::write_line("[ ok ] terminal: ctrl-c stops 1 call(s)"); }
                if let Some(p) = con.s.host.jobs.last().copied().filter(|p| Some(*p) != before) {
                    let n = proc::interrupt(&[p], con.s.me.uid);
                    serial::write_line(&format!("[ ok ] terminal: ctrl-c sent SIGINT to {} program(s)", n));
                }
            }
            r
        };
    // Long work goes on in the main loop, and the caller waits for the end of it (`jobs_step`).
    if let Some(job) = r.later {
        let cwd = con.s.cwd.clone();
        proc::now_waits(&req);
        con.job_waits.push(JobWait { req, job, cwd });
        if front { return r.effects; }
        con.s.me = saved.0; con.s.cwd = saved.1;
        return Vec::new();
    }
    let mut body = format!("{}\n{}\n{}\n{}\0", con.s.cwd, con.s.me.name, con.s.me.home, if con.s.me.admin { 1 } else { 0 });
    for l in &r.lines { body.push_str(l); body.push('\n'); }
    // A changed account (`become`) moves the caller with it; initd's borrowed rights for the unit folder never do.
    if con.s.me.uid != req.uid && !unit_read {
        if front { con.queue.clear(); if !con.been.contains(&req.uid) { con.been.push(req.uid); } }
        proc::set_user(req.pid, con.s.me.uid, &con.s.me.name.clone());
    }
    proc::answer_call(&req, body.as_bytes());
    if front { r.effects } else { con.s.me = saved.0; con.s.cwd = saved.1; Vec::new() }
}

/// The call a byte-stream open is checked as: `read` for `r`, `put` for `w` and `a`.
pub(crate) fn open_as(args: &[&str]) -> u8 { if args.get(1).copied() == Some("r") { aush::calls::READ } else { aush::calls::PUT } }

/// The shell call a data request is checked as: `look` for a listing, `info` for a stat, and for an open what
/// `open_as` says.
pub(crate) fn checked_as(id: u8, args: &[&str]) -> u8 {
    match id { sysabi::CALL_LIST => aush::calls::LOOK, sysabi::CALL_STAT => aush::calls::INFO, _ => open_as(args) }
}

/// File locks and watches for `serve`: the answer line, or None when the lock request waits.
pub(crate) fn file_service(con: &mut Console, req: &proc::CallReq, id: u8, args: &[&str]) -> Option<String> {
    use proc::sysabi::Errno;
    let fail = |e: Errno, why: &str| Some(format!("{}{} {}", aurora_gfx::provider::style::ERR, e as i32, why));
    let ok = Some(String::from("ok"));
    let cred = con.s.cred();
    let fs_fail = |e: aurafs::FsError| match e {
        aurafs::FsError::NotFound => fail(Errno::NoEnt, "no such file or folder"),
        aurafs::FsError::Denied => fail(Errno::Acces, "access denied"),
        e => fail(Errno::Inval, e.as_str()),
    };
    match id {
        sysabi::CALL_FLOCK => {
            let (Some(path), Some(mode)) = (args.first(), args.get(1)) else { return fail(Errno::Inval, "usage: path sh|ex|un timeout") };
            let path = con.s.abs(path);
            if *mode == "un" { return if con.locks.unlock(&path, req.pid) { ok } else { fail(Errno::Inval, "not locked by this process") }; }
            let exclusive = match *mode { "ex" => true, "sh" => false, _ => return fail(Errno::Inval, "mode is sh, ex or un") };
            if !proc::ids_of(req.pid).is_some_and(|(_, uid, _)| uid == req.uid)
                || con.s.label_of(&path) > con.s.clearance(&cred) { return fail(Errno::Acces, "access denied"); }
            if let Err(e) = con.s.fs.stat(&cred, &path) { return fs_fail(e); }
            // A process that ended let go of its locks, even before the next housekeeping pass.
            for pid in con.locks.pids() { if !proc::alive(pid) { con.locks.release(pid); } }
            con.locks.drop_waiters(&proc::still_wanted);
            let Some(timeout) = args.get(2).map_or(Some(0), |t| t.parse::<i64>().ok()) else { return fail(Errno::Inval, "timeout is a number of ms") };
            // Both lock admission directions run on the BSP: an exclusive
            // holder cannot coexist with a live writable mapping or pending
            // writeback, including a mapping owned by the same process.
            let fs = &con.s.fs;
            match con.locks.try_lock_checked(&path, req.pid, exclusive, &mut |p| fs.writable_mapping_lock_domain(p)) {
                Ok(()) => ok,
                Err(fslock::Refused::Limit) => fail(Errno::Again, "too many locks"),
                Err(fslock::Refused::TimedOut) => fail(Errno::Again, "the lock request timed out"),
                Err(fslock::Refused::Busy(p)) if timeout == 0 => fail(Errno::Again, &format!("held by process {}", p)),
                Err(fslock::Refused::Mapped) if timeout == 0 => fail(Errno::Again, "a writable mapping or pending writeback is active"),
                Err(fslock::Refused::Busy(_) | fslock::Refused::Mapped) => {
                    let now = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
                    let deadline = if timeout < 0 { u64::MAX } else { now.saturating_add(timeout as u64) };
                    con.locks.wait(fslock::Waiter { req: req.clone(), path, pid: req.pid, exclusive, deadline });
                    proc::now_waits(req);
                    None
                }
            }
        }
        sysabi::CALL_WATCH => {
            let (Some(path), Some(h)) = (args.first(), args.get(1).and_then(|h| h.parse::<u32>().ok())) else { return fail(Errno::Inval, "usage: path handle [r]") };
            let path = con.s.abs(path);
            if cred.uid != req.uid || !proc::ids_of(req.pid).is_some_and(|(_, uid, _)| uid == req.uid)
                || con.s.fs.watch_label_at(&path) > con.s.clearance(&cred) { return fail(Errno::Acces, "access denied"); }
            if let Err(e) = con.s.fs.stat(&cred, &path) { return fs_fail(e); }
            let Some(group) = proc::group_of(req.pid) else { return fail(Errno::Srch, "no such process") };
            if !chan::is_message(group, h) { return fail(Errno::BadF, "not a message channel end of this process"); }
            let recursive = args.get(2).is_some_and(|f| f.contains('r'));
            // What changed before this is for those who watched then.
            con.tell_changes();
            let w = fslock::Watch { pid: req.pid, group, handle: h, uid: cred.uid, path, recursive, overflow: false };
            if con.watches.add(w).is_err() { return fail(Errno::Again, "too many watches"); }
            con.s.fs.track_changes(true);
            ok
        }
        _ => {
            let Some(h) = args.first().and_then(|h| h.parse::<u32>().ok()) else { return fail(Errno::Inval, "usage: handle [path]") };
            let path = args.get(1).map(|p| con.s.abs(p));
            let n = con.watches.remove(req.pid, h, path.as_deref());
            con.track_as_needed();
            if n == 0 { fail(Errno::NoEnt, "no such watch") } else { ok }
        }
    }
}

/// Whether a program that waited for a lock on `path` may still read the file, as when it asked.
fn lock_allowed(s: &mut Sess, once: &[(u32, u16)], req: &proc::CallReq, path: &str) -> bool {
    // Async callers can narrow their veil or change effective uid while the
    // request waits. Recheck both, then current account DAC and MAC before
    // granting a lock on a pathname whose permissions may also have changed.
    if !proc::ids_of(req.pid).is_some_and(|(_, uid, _)| uid == req.uid) { return false; }
    if proc::veil_of(req.pid).is_some_and(|v| !v.allows(path, apppkg::VEIL_READ)) { return false; }
    let Some(account) = s.accounts.iter().find(|a| a.uid == req.uid) else { return false };
    let cred = Cred { uid: account.uid, admin: account.admin };
    let home = account.home.clone();
    if s.label_of(path) > s.clearance(&cred) || s.fs.stat(&cred, path).is_err() { return false; }
    let (app, declared) = proc::app_of(req.pid).unwrap_or_default();
    let (mut effective, blocked) = s.app_access(req.uid, &app, declared);
    for (p, m) in once { if *p == req.pid { effective = effective.or(apppkg::Perms(*m)); } }
    let caller = apppkg::Caller { app: &app, home: &home, declared: apppkg::Perms(declared), effective, blocked };
    let ok = apppkg::check(&caller, aush::calls::READ, &[path], &|p: &str| String::from(p)) == apppkg::Verdict::Allow;
    if !ok { serial::write_line(&format!("[deny] app {} pid {}: a lock it waited for needs files.read", app, req.pid)); }
    ok
}

impl Console {
    /// Answers a held file-service request with one line, after the usual header.
    pub(crate) fn answer_later(&self, req: &proc::CallReq, line: &str) { self.answer_from(req, None, &[String::from(line)]) }
    /// The same with any number of lines, for a caller in the folder `cwd`.
    fn answer_from(&self, req: &proc::CallReq, cwd: Option<&str>, lines: &[String]) {
        // The held network waits of printd, timed and updaterd are answered under their own accounts (they have no other calls to hold).
        let service = net_service(req.uid, req.pid, sysabi::CALL_NET_WAIT);
        let Some(acc) = self.s.accounts.iter().find(|a| a.uid == req.uid).or(service.as_ref()) else { return };
        let mut body = format!("{}\n{}\n{}\n{}\0", cwd.unwrap_or(&acc.home), acc.name, acc.home, if acc.admin { 1 } else { 0 });
        for l in lines { body.push_str(l); body.push('\n'); }
        proc::answer_call(req, body.as_bytes());
    }

    /// Long copies, backups and the like: some of each a pass. Whoever waits for one is answered when it is done; one that
    /// nobody waits for any more ends.
    pub(crate) fn jobs_step(&mut self) {
        let s = &mut self.s;
        self.job_waits.retain(|w| { let wanted = proc::alive(w.req.pid) && proc::still_wanted(&w.req); if !wanted { s.job_stop(w.job); } wanted });
        if s.jobs_running() == 0 { return; }
        let (locks, waits) = (&self.locks, &self.job_waits);
        // pid 0 owns no user file locks: if a caller vanished, even its
        // cancellation cleanup must respect any retained destination locks.
        let done = s.jobs_pass_checked(&mut |job, path| {
            let pid = waits.iter().find(|w| w.job == job).map_or(0, |w| w.req.pid);
            // A whole-volume maintenance job denotes its scope by "/".
            let holder = if path == "/" { locks.write_tree_blocked(path, pid) } else { locks.write_blocked(path, pid) };
            holder.map(|p| format!("{} is locked by process {}; inspect any retained copies", path, p))
        });
        for d in done {
            match self.job_waits.iter().position(|w| w.job == d.job) {
                Some(i) => { let w = self.job_waits.remove(i); if proc::begin(&w.req) { self.answer_from(&w.req, Some(&w.cwd), &d.lines); } }
                None => for l in &d.lines { klog!("[{}] {}", if l.starts_with(aurora_gfx::provider::style::ERR) { "warn" } else { " ok " }, aurora_gfx::provider::style::strip(l)); },
            }
        }
    }

    /// Held `CALL_NET_WAIT` calls: looked at again when frames came in and once per 10 ms tick; answered when a connection they want is
    /// ready or their time passes, dropped when their process ended.
    fn net_waits_step(&mut self, now_ms: u64) {
        if self.net_waits.is_empty() { return; }
        let arrived = self.s.host.hw.nic.as_mut().is_some_and(|n| core::mem::take(&mut n.arrived));
        if !arrived && now_ms == self.net_waits_ms { return; }
        self.net_waits_ms = now_ms;
        self.net_waits.retain(|w| proc::alive(w.req.pid) && proc::still_wanted(&w.req));
        let waits = core::mem::take(&mut self.net_waits);
        for w in waits {
            let ready = self.s.host.hw.nic.as_mut().map(|n| n.sock_poll(w.req.pid, &w.ids));
            match ready {
                Some(Ok(r)) => match net_wait_answer(&w.ids, &r, w.want) {
                    Some(line) => self.answer_later(&w.req, &line),
                    None if now_ms >= w.until_ms => self.answer_later(&w.req, "ok 0"),
                    None => self.net_waits.push(w),
                },
                Some(Err(e)) => self.answer_later(&w.req, &net_err(proc::sysabi::Errno::Pipe, &e)),
                None => self.answer_later(&w.req, &net_err(proc::sysabi::Errno::Pipe, "no network adapter")),
            }
        }
    }

    /// Locks of processes that ended, waiting locks granted or timed out, and change notices.
    pub(crate) fn files_housekeeping(&mut self, now_ms: u64) {
        for pid in self.locks.pids() { if !proc::alive(pid) { self.locks.release(pid); } }
        if !self.files.open.is_empty() || !self.files.level.is_empty() || !self.files.mapped.is_empty() { self.s.files_reap(&mut self.files, proc::alive); }
        // Network connections of processes that ended are closed.
        if let Some(n) = self.s.host.hw.nic.as_mut() { if n.socks().iter().any(|x| !proc::alive(x.1)) { n.sock_reap(); } }
        self.net_waits_step(now_ms);
        self.locks.drop_waiters(&proc::still_wanted);
        let (s, once, mut lost) = (&mut self.s, &self.once, Vec::new());
        // The two callbacks are called serially by service_checked. A
        // mapping conflict keeps a request queued without beginning it.
        let (granted, expired) = {
            let s = core::cell::RefCell::new(s);
            self.locks.service_checked(now_ms,
                &mut |path| s.borrow().fs.writable_mapping_lock_domain(path),
                &mut |r, path| {
                    if !proc::begin(r) { return false; }
                    // Recheck permission just before granting a waiting request.
                    let ok = lock_allowed(&mut **s.borrow_mut(), once, r, path);
                    if !ok { lost.push(r.clone()); }
                    ok
                })
        };
        for r in granted { self.answer_later(&r, "ok"); }
        for r in lost { self.answer_later(&r, &format!("{}{} the permission to read this file was taken away", aurora_gfx::provider::style::ERR, proc::sysabi::Errno::Acces as i32)); }
        for (r, e) in expired {
            let why = match e { fslock::Refused::Busy(p) => format!("still held by process {} when the timeout passed", p), fslock::Refused::Limit => String::from("too many locks"), fslock::Refused::TimedOut => String::from("the lock request timed out"), fslock::Refused::Mapped => String::from("a writable mapping or pending writeback was still active when the timeout passed") };
            self.answer_later(&r, &format!("{}{} {}", aurora_gfx::provider::style::ERR, proc::sysabi::Errno::Again as i32, why));
        }
        self.tell_changes();
    }

    /// Changes are written down only while somebody waits for them.
    fn track_as_needed(&mut self) { self.s.fs.track_changes(!self.watches.list.is_empty() || self.shown.waits); }

    /// Tells the programs that watch, and the desktop, what changed since the last time.
    pub(crate) fn tell_changes(&mut self) {
        if self.watches.list.is_empty() && !self.shown.waits { return; }
        self.watches.list.retain(|w| proc::alive(w.pid));
        let (changes, lost) = self.s.fs.take_changes();
        if lost { for w in &mut self.watches.list { w.overflow = true; } }
        if self.shown.waits && (lost || changes.iter().any(|c| self.shown.shows(&c.path, !matches!(c.kind, aurafs::ChangeKind::Modify | aurafs::ChangeKind::Attrib)))) {
            (self.shown.waits, self.shown.changed) = (false, true);
        }
        let mut dead: Vec<(u32, u32, Option<String>)> = Vec::new();
        for w in &mut self.watches.list {
            // Revalidate before any delivery, but do not walk the file
            // system on every housekeeping tick when nothing is queued.
            if changes.is_empty() && !w.overflow { continue; }
            // A watch belongs to its registration uid and group, but never
            // retains the old admin bit, clearance, permission or path veil.
            let (pid, registered_uid, group) = (w.pid, w.uid, w.group);
            let owner_live = || proc::ids_of(pid).is_some_and(|(_, uid, _)| uid == registered_uid)
                && proc::group_of(pid) == Some(group);
            if !owner_live() { dead.push((w.pid, w.handle, None)); continue; }
            let Some(account) = self.s.accounts.iter().find(|a| a.uid == w.uid) else {
                dead.push((w.pid, w.handle, None)); continue;
            };
            let cred = Cred { uid: account.uid, admin: account.admin };
            let clear = self.s.clearance(&cred);
            let home = account.home.clone();
            let (app, declared) = proc::app_of(w.pid).unwrap_or_default();
            let (mut effective, blocked) = self.s.app_access(w.uid, &app, declared);
            for (pid, m) in &self.once { if *pid == w.pid { effective = effective.or(apppkg::Perms(*m)); } }
            let caller = apppkg::Caller { app: &app, home: &home, declared: apppkg::Perms(declared), effective, blocked };
            let shell = w.pid == self.shell || self.parked_shells.iter().any(|p| p.shell == w.pid);
            let veil = proc::veil_of(w.pid);
            let permits = |path: &str| {
                !veil.as_ref().is_some_and(|v| !v.allows(path, apppkg::VEIL_READ))
                    && (shell || apppkg::check(&caller, aush::calls::READ, &[path], &|p| String::from(p)) == apppkg::Verdict::Allow)
            };
            if !permits(&w.path) || self.s.fs.watch_label_at(&w.path) > clear
                || !self.s.fs.watch_readable(&cred, &w.path, true) {
                dead.push((w.pid, w.handle, Some(w.path.clone())));
                continue;
            }
            let live_path = self.s.fs.watch_readable(&cred, &w.path, false);
            if w.overflow && live_path {
                if !owner_live() { dead.push((w.pid, w.handle, None)); continue; }
                match proc::notify(w.group, w.handle, &fslock::event(sysabi::FSW_OVERFLOW, 0, &w.path)) {
                    Ok(true) => w.overflow = false,
                    Ok(false) => continue,
                    Err(_) => { dead.push((w.pid, w.handle, None)); continue; }
                }
            }
            for c in &changes {
                // A disk that went, or a folder that was moved, took it along.
                let along = matches!(c.kind, aurafs::ChangeKind::Remove | aurafs::ChangeKind::MovedFrom) && fslock::matches(&c.path, true, &w.path);
                if !along && (!live_path || !fslock::matches(&w.path, w.recursive, &c.path)) { continue; }
                if !permits(&c.path) || !self.s.fs.may_see_mac(&cred, c, &w.path, clear) { continue; }
                if !owner_live() { dead.push((w.pid, w.handle, None)); break; }
                match proc::notify(w.group, w.handle, &fslock::event(c.kind as u8, c.cookie, if along { &w.path } else { &c.path })) {
                    Ok(true) => {}
                    Ok(false) => { w.overflow = true; break; }
                    Err(_) => { dead.push((w.pid, w.handle, None)); break; }
                }
            }
            if !live_path { dead.push((w.pid, w.handle, Some(w.path.clone()))); }
        }
        for (pid, h, path) in dead { self.watches.remove(pid, h, path.as_deref()); }
        self.track_as_needed();
    }
}

/// Requests to the HTTP server, answered from `/public` as an anonymous
/// user: AuraFS itself refuses anything Private, and paths are confined to
/// `/public` after normalisation, so `..` cannot climb out.
pub(crate) fn http_public(fs: &mut aurafs::AuraFs<Disk>, raw: &str) -> drivers::stack::Reply {
    const TXT: &str = "text/plain; charset=utf-8";
    let anon = Cred { uid: 65534, admin: false };
    let path = raw.split(['?', '#']).next().unwrap_or("/");
    let mut dec = Vec::new();
    let b = path.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            if let Some(v) = core::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) { dec.push(v); i += 3; continue; }
        }
        dec.push(b[i]); i += 1;
    }
    let rel = String::from_utf8_lossy(&dec).into_owned();
    let full = aurafs::normalize("/public", rel.trim_start_matches('/'));
    if full != "/public" && !full.starts_with("/public/") { return (403, TXT, b"outside /public\n".to_vec()); }
    // Visitors have public clearance: anything labelled above it is not there for them.
    if aush::mac::label_on(fs, &full) > 0 { return (404, TXT, b"not found\n".to_vec()); }
    let st = match fs.stat(&anon, &full) { Ok(s) => s, Err(_) => return (404, TXT, b"not found\n".to_vec()) };
    if st.kind == aurafs::NodeKind::Dir {
        let Ok(list) = fs.list(&anon, &full) else { return (403, TXT, b"not readable\n".to_vec()) };
        let shown = if full == "/public" { "/" } else { &full["/public".len()..] };
        let mut h = format!("<!doctype html><meta charset=utf-8><title>AuroraOS {}</title><h1>Index of {}</h1><ul>", shown, shown);
        let base = if shown.ends_with('/') { String::from(shown) } else { format!("{}/", shown) };
        for e in &list {
            if aush::mac::label_on(fs, &format!("{}/{}", full, e.name)) > 0 { continue; }
            let d = if e.kind == aurafs::NodeKind::Dir { "/" } else { "" };
            let esc = e.name.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
            h.push_str(&format!("<li><a href=\"{}{}{}\">{}{}</a></li>", base, esc.replace(' ', "%20"), d, esc, d));
        }
        h.push_str("</ul><p>Served by AuroraOS with smoltcp</p>\n");
        return (200, "text/html; charset=utf-8", h.into_bytes());
    }
    if st.size > drivers::stack::ipc::FETCH_MAX as u64 { return (413, TXT, b"file too large to serve\n".to_vec()); }
    match fs.read_file(&anon, &full) {
        Ok(d) => {
            let ext = full.rsplit('.').next().unwrap_or("");
            let ct = match ext { "txt" | "md" | "log" => TXT, "html" | "htm" => "text/html; charset=utf-8", "csv" => "text/csv", "json" => "application/json", "gz" => "application/gzip", "png" => "image/png", _ => "application/octet-stream" };
            (200, ct, d)
        }
        Err(_) => (403, TXT, b"not readable\n".to_vec()),
    }
}

/// While `desktopd` works on a command (a redraw takes 100 ms or more): the network, pages from the swap area, programs that
/// start programs or map files, parents that wait for a child that ended, and one waiting call that neither draws nor
/// asks the desktop for anything. A file call used to wait for the whole redraw.
/// One at a time, so that `desktopd`'s own questions and its finished picture do not wait for a queue. The shell's
/// calls stay with the main loop: they can change the desktop.
pub(crate) fn between_draws(con: &mut Console) {
    use aush::calls as k;
    net_between(con);
    memserve::pageins(&mut con.s);
    memserve::programs(&mut con.s, &mut con.files, &con.locks);
    proc::settle_exits();
    let plain = |c: u8| is_read(c) || matches!(c, sysabi::CALL_FWRITE | k::PUT | k::ADD);
    for req in proc::take_calls_of(&plain, con.shell, 1) {
        BETWEEN.fetch_add(1, Ordering::Relaxed);
        let _ = serve(con, req);
    }
}
/// Calls served while the desktop worked on a command.
pub(crate) static BETWEEN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Calls that only look at files (an open may also make one; the bytes come with later calls).
fn is_read(c: u8) -> bool {
    use aush::calls as k;
    matches!(c, sysabi::CALL_OPEN | sysabi::CALL_FREAD | sysabi::CALL_CLOSE | sysabi::CALL_LIST | sysabi::CALL_STAT | k::HERE | k::LOOK | k::READ | k::INFO)
}

/// Reads served ahead of the queue at one point of the kernel loop, so that a program reading without pause leaves
/// the rest of the pass its time.
const READS_AHEAD: usize = 4;
/// Reads served ahead of their turn since boot.
pub(crate) static READ_AHEAD: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Serves the file reads that are waiting: after each write and between the loop's slow phases. A read that arrived
/// while a write was committed used to wait for the rest of that pass as well, a frame included.
pub(crate) fn reads(con: &mut Console) {
    for req in proc::take_calls_of(&is_read, con.shell, READS_AHEAD) {
        READ_AHEAD.fetch_add(1, Ordering::Relaxed);
        let _ = serve(con, req);
    }
}

/// Between the kernel loop's slow phases: moves frames between the adapter and netd, and serves the programs'
/// waiting network calls (open, send, receive, close), so a program sending call after call, and the ACKs that
/// pace a TCP sender, do not each wait a whole pass of the loop (100 ms or more while it draws).
pub(crate) fn net_between(session: &mut Console) {
    let Some(n) = session.s.host.hw.nic.as_mut() else { return };
    n.poll();
    if n.service().is_none() { return; }
    let net = |c: u8| matches!(c, sysabi::CALL_NET_OPEN | sysabi::CALL_NET_SEND | sysabi::CALL_NET_RECV | sysabi::CALL_NET_SET | sysabi::CALL_NET_CLOSE);
    for req in proc::take_calls_of(&net, session.shell, usize::MAX) { let _ = serve(session, req); }
    if let Some(n) = session.s.host.hw.nic.as_mut() { n.poll(); }
    session.net_waits_step(arch::idt::TICKS.load(Ordering::Relaxed) * 10);
}
