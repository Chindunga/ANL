//! File locks and change watches (ABI 1.7): exclusive and shared locks, a writer refused while another process
//! holds the file, a waiting lock granted when the holder lets go, a timeout, locks released when a process
//! ends, and change notices for create, modify, move and remove in a watched folder. The other process is a
//! second `locktest` (started with a channel end as its handle 0), so both may use the same data folder.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("locktest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }

/// A file request; true if it was refused because of someone else's lock.
fn request(id: u8, args: &[&[u8]]) -> bool {
    let mut req = [0u8; 600];
    let mut n = 0;
    req[n] = id; n += 1;
    for a in args { req[n] = 0; n += 1; req[n..n + a.len()].copy_from_slice(a); n += a.len(); }
    let mut r = [0u8; 512];
    let got = call(&req[..n], &mut r).min(r.len());
    r[..got].windows(9).any(|w| w == b"locked by")
}

struct Path { b: [u8; 200], n: usize }
impl Path {
    fn push(&mut self, s: &[u8]) -> &mut Self { self.b[self.n..self.n + s.len()].copy_from_slice(s); self.n += s.len(); self }
    fn s(&self) -> &str { core::str::from_utf8(&self.b[..self.n]).unwrap_or("") }
    fn with(&self, s: &[u8]) -> Path { let mut p = Path { b: self.b, n: self.n }; p.push(s); p }
}

/// The next change notice: (kind, cookie, path length, path ends with `tail`).
fn notice(h: u32, tail: &[u8]) -> Option<(u8, u32, bool)> {
    chan_wait(&[h], 2000).ok()?;
    let mut buf = [0u8; 300];
    let (n, _) = chan_read(h, &mut buf, &mut []).ok()?;
    if n < 8 { return None; }
    Some((buf[0], u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]), buf[8..n].ends_with(tail)))
}

/// Starts `lockkid` with mode `m` on `file`; returns (pid, our end of its channel).
fn kid(m: u8, file: &str) -> Option<(u32, u32)> {
    let (a, b) = chan_create().ok()?;
    let pid = spawn_with_handle("locktest", b).ok()?;
    let mut msg = [0u8; 220];
    msg[0] = m;
    msg[1..1 + file.len()].copy_from_slice(file.as_bytes());
    chan_write(a, &msg[..1 + file.len()], &[]).ok()?;
    Some((pid, a))
}
/// The kid's report: up to 4 numbers.
fn report(h: u32) -> [u64; 4] {
    let mut out = [u64::MAX; 4];
    if chan_wait(&[h], 10_000).is_err() { return out; }
    let mut buf = [0u8; 64];
    let Ok((n, _)) = chan_read(h, &mut buf, &mut []) else { return out };
    for (i, c) in buf[..n].chunks(8).take(4).enumerate() { if c.len() == 8 { out[i] = u64::from_le_bytes(c.try_into().unwrap()); } }
    out
}

// ---- the second process: reads a mode byte and the file path from handle 0, runs one scenario and reports
// up to four numbers (u64 LE) back through handle 0.
fn send(v: &[u64]) {
    let mut b = [0u8; 32];
    for (i, x) in v.iter().enumerate() { b[i * 8..i * 8 + 8].copy_from_slice(&x.to_le_bytes()); }
    let _ = chan_write(0, &b[..v.len() * 8], &[]);
}
fn kid_main() -> i32 {
    let mut m = [0u8; 220];
    let Ok((n, _)) = chan_read(0, &mut m, &mut []) else { return 11 };
    let path = core::str::from_utf8(&m[1..n]).unwrap_or("");
    match m[0] {
        b'a' => {
            let busy = flock(path, "sh", Some(0)) == Err(Errno::Again);
            let mut req = [0u8; 300];
            let mut k = 0;
            req[k] = 0x17; k += 1;
            for a in [path.as_bytes(), b"from the kid"] { req[k] = 0; k += 1; req[k..k + a.len()].copy_from_slice(a); k += a.len(); }
            let mut r = [0u8; 512];
            let got = call(&req[..k], &mut r).min(r.len());
            let refused = r[..got].windows(9).any(|w| w == b"locked by");
            let t0 = uptime_ms();
            let granted = flock(path, "sh", None).is_ok();
            let at = uptime_ms();
            send(&[busy as u64, refused as u64, if granted { at - t0 } else { u64::MAX }, at]);
        }
        b't' => {
            let t0 = uptime_ms();
            let r = flock(path, "sh", Some(200));
            send(&[(r == Err(Errno::Again)) as u64, uptime_ms() - t0]);
        }
        b's' => send(&[flock(path, "sh", Some(0)).is_ok() as u64]),
        // Holds the lock until told to go on.
        b'h' => {
            send(&[flock(path, "ex", Some(0)).is_ok() as u64]);
            let _ = chan_wait(&[0], 20_000);
        }
        b'x' => {
            send(&[flock(path, "ex", Some(0)).is_ok() as u64]);
            sleep(200);
        }
        b'v' => {
            let Ok((qa, qb)) = chan_create() else { return 13 };
            let mut rq = [0u8; 300];
            let mut k = 0;
            rq[k] = CALL_FLOCK; k += 1;
            for a in [path.as_bytes(), b"sh", b"5000"] { rq[k] = 0; k += 1; rq[k..k + a.len()].copy_from_slice(a); k += a.len(); }
            let queued = call_async(&rq[..k], qa, 1).is_ok() && chan_wait(&[qb], 250) == Err(Errno::Again);
            let veiled = unveil("/tmp/locktest-elsewhere", UNVEIL_READ).is_ok() && unveil_lock().is_ok();
            send(&[queued as u64, veiled as u64]);
            let mut ans = [0u8; 600];
            let denied = chan_wait(&[qb], 5000).is_ok() && chan_read(qb, &mut ans, &mut []).is_ok_and(|(n, _)| {
                ans[0] == 1 && ans[..n].windows(4).any(|w| w == b"\x0313 ")
            });
            send(&[denied as u64]);
            let _ = chan_wait(&[0], 5000);
        }
        b'w' => {
            let Ok((wa, wb)) = chan_create() else { return 16 };
            let watched = fs_watch(path, wa, false).is_ok();
            let veiled = unveil("/tmp/locktest-elsewhere", UNVEIL_READ).is_ok() && unveil_lock().is_ok();
            send(&[watched as u64, veiled as u64]);
            // The other process has observed the edit before it sends go.
            if chan_wait(&[0], 5000).is_err() { return 17; }
            let quiet = chan_wait(&[wb], 500) == Err(Errno::Again);
            send(&[quiet as u64, (fs_unwatch(wa) == Err(Errno::NoEnt)) as u64]);
        }
        b'u' => {
            let held = flock(path, "ex", Some(0)).is_ok();
            let veiled = unveil("/tmp/locktest-elsewhere", UNVEIL_READ).is_ok() && unveil_lock().is_ok();
            send(&[held as u64, veiled as u64, flock(path, "un", None).is_ok() as u64]);
        }
        _ => return 12,
    }
    0
}

fn main() -> i32 {
    let mut args_buf = [0u8; 64];
    let recording_lock = arg_block(args_into(&mut args_buf)).0.next() == Some("recording-lock");
    // Started by another locktest: handle 0 is our end of its channel (the first one has no handle 0).
    if !recording_lock && chan_wait(&[0], 3000) == Ok(0) { return kid_main(); }
    let mut r = [0u8; 512];
    let n = call(&[0x12], &mut r).min(r.len());
    let head = core::str::from_utf8(&r[..n]).unwrap_or("");
    let home = head.split('\n').nth(2).unwrap_or("/home");
    let mut dir = Path { b: [0; 200], n: 0 };
    dir.push(home.as_bytes());
    for part in [&b"/Library"[..], b"/Application Support", b"/locktest"] { dir.push(part); let _ = request(0x15, &[&dir.b[..dir.n]]); }
    if recording_lock {
        // For the legacy audio QEMU test: keep the same destination locked
        // across a shell recording start or completion, and write a sentinel
        // while owning the lock. Another process must not overwrite it.
        let file = dir.with(b"/record-guard.wav");
        let p = file.s();
        let held = match flock(p, "ex", Some(0)) {
            Ok(()) => true,
            Err(Errno::NoEnt) => {
                let _ = request(0x16, &[p.as_bytes(), b"recording lock sentinel"]);
                flock(p, "ex", Some(0)).is_ok()
            }
            Err(_) => false,
        };
        if !held { say("locktest: recording holder BAD\n"); return 16; }
        let _ = request(0x16, &[p.as_bytes(), b"recording lock sentinel"]);
        Line::new().s("locktest: recording holder ").u(pid()).s(" locked").say();
        sleep(30_000);
        let _ = flock(p, "un", None);
        return 0;
    }
    let file = dir.with(b"/shared.txt");
    let sub = dir.with(b"/sub");
    let _ = request(0x15, &[sub.s().as_bytes()]);
    let _ = request(0x16, &[file.s().as_bytes(), b"first"]);

    // Watches.
    let Ok((wa, wb)) = chan_create() else { return 1 };
    ok("a watch on the folder", fs_watch(dir.s(), wa, false).is_ok());
    ok("a missing path is NoEnt", fs_watch(dir.with(b"/nothing").s(), wa, false) == Err(Errno::NoEnt));
    ok("an unknown handle is BadF", fs_watch(dir.s(), 4321, false) == Err(Errno::BadF));
    ok("another user's home is Acces", fs_watch("/home/bob", wa, false) == Err(Errno::Acces));
    // Written down for the first watch, but older than the second one.
    let Ok((la, lb)) = chan_create() else { return 1 };
    let _ = request(0x17, &[file.s().as_bytes(), b"earlier"]);
    let late = fs_watch(dir.s(), la, false).is_ok();
    ok("a change before a watch is not sent to it", late && notice(wb, b"/shared.txt").is_some_and(|e| e.0 == FSW_MODIFY && e.2) && chan_wait(&[lb], 300) == Err(Errno::Again) && fs_unwatch(la).is_ok());
    let new = dir.with(b"/new.txt");
    let moved = dir.with(b"/moved.txt");
    // Consume each event before invalidating the name it describes. The
    // kernel rejects stale create/modify notices for a vanished pathname.
    let _ = request(0x16, &[new.s().as_bytes(), b"hello"]);
    let c = notice(wb, b"/new.txt");
    ok("create is noticed", c.is_some_and(|e| e.0 == FSW_CREATE && e.2));
    let _ = request(0x17, &[new.s().as_bytes(), b"more"]);
    let m = notice(wb, b"/new.txt");
    ok("append is noticed as modify", m.is_some_and(|e| e.0 == FSW_MODIFY && e.2));
    let _ = request(0x19, &[new.s().as_bytes(), moved.s().as_bytes()]);
    let f = notice(wb, b"/new.txt");
    let t = notice(wb, b"/moved.txt");
    ok("a move is two notices with one cookie", matches!((f, t), (Some((FSW_MOVED_FROM, x, true)), Some((FSW_MOVED_TO, y, true))) if x == y && x != 0));
    let _ = request(0x18, &[moved.s().as_bytes()]);
    let d = notice(wb, b"/moved.txt");
    ok("remove is noticed", d.is_some_and(|e| e.0 == FSW_REMOVE && e.2));
    let outside = sub.with(b"/deeper.txt");
    let _ = request(0x16, &[outside.s().as_bytes(), b"elsewhere"]);
    let _ = request(0x18, &[outside.s().as_bytes()]);
    ok("changes below its entries are not sent", chan_wait(&[wb], 300) == Err(Errno::Again));
    ok("ending the watch", fs_unwatch(wa).is_ok() && fs_unwatch(wa) == Err(Errno::NoEnt));
    let _ = request(0x16, &[new.s().as_bytes(), b"after"]);
    ok("no notices after it ends", chan_wait(&[wb], 300) == Err(Errno::Again));
    let _ = request(0x18, &[new.s().as_bytes()]);

    // Verify the same confirmed edit reaches an unchanged watch, but not
    // a watch which was registered before its owner narrowed the veil.
    let fp = file.s();
    let parent_watch = fs_watch(fp, wa, false).is_ok();
    let Some((kw, hw)) = kid(b'w', fp) else { return 18 };
    let rep = report(hw);
    ok("watching caller narrowed its veil", rep[0] == 1 && rep[1] == 1);
    let _ = request(0x17, &[fp.as_bytes(), b"after veil"]);
    let observed = parent_watch && notice(wb, b"/shared.txt").is_some_and(|e| e.0 == FSW_MODIFY && e.2);
    ok("unchanged watch receives the edit", observed);
    let _ = chan_write(hw, b"go", &[]);
    let rep = report(hw);
    ok("veiled watch receives no notice", observed && rep[0] == 1);
    ok("revoked watch is removed", rep[1] == 1);
    let _ = wait(kw);
    let _ = fs_unwatch(wa);

    // Locks.
    ok("an exclusive lock", flock(fp, "ex", Some(0)).is_ok());
    ok("taking it again converts it", flock(fp, "ex", Some(0)).is_ok());
    ok("a missing file is NoEnt", flock(dir.with(b"/nothing").s(), "ex", Some(0)) == Err(Errno::NoEnt));
    ok("a bad mode is Inval", flock(fp, "xx", Some(0)) == Err(Errno::Inval));
    let Some((k1, h1)) = kid(b'a', fp) else { return 2 };
    sleep(400);
    ok("the holder still writes", !request(0x17, &[fp.as_bytes(), b"by the holder"]));
    let unlocked_at = uptime_ms();
    ok("unlocking wakes the waiter", flock(fp, "un", None).is_ok());
    let rep = report(h1);
    ok("the other process could not lock at once", rep[0] == 1);
    ok("its write was refused while the file was locked", rep[1] == 1);
    Line::new().s("locktest: the waiter waited ").u(rep[2]).s(" ms").say();
    ok("its waiting lock was granted after the unlock", rep[2] >= 100 && rep[2] < 5000 && rep[3] >= unlocked_at);
    ok("the waiter ended", matches!(wait(k1), Ok((_, 0))));
    ok("its shared lock went with it", flock(fp, "ex", Some(0)).is_ok());
    let Some((k2, h2)) = kid(b't', fp) else { return 3 };
    let rep = report(h2);
    Line::new().s("locktest: the timed lock gave up after ").u(rep[1]).s(" ms").say();
    ok("a timed lock gives up with Again", rep[0] == 1 && rep[1] >= 200 && rep[1] < 2000);
    let _ = wait(k2);
    ok("shared locks go together", flock(fp, "sh", Some(0)).is_ok());
    let Some((k3, h3)) = kid(b's', fp) else { return 4 };
    ok("another reader takes a shared lock", report(h3)[0] == 1);
    let _ = wait(k3);
    let _ = flock(fp, "un", None);
    // Withdrawing a request (ABI 1.26): the kid holds the lock while two requests of ours wait for it.
    let Some((k5, h5)) = kid(b'h', fp) else { return 6 };
    ok("the other process holds the lock", report(h5)[0] == 1);
    let Ok((qa, qb)) = chan_create() else { return 1 };
    let mut rq = [0u8; 300];
    let mut k = 0;
    rq[k] = CALL_FLOCK; k += 1;
    for a in [fp.as_bytes(), b"ex", b"-1"] { rq[k] = 0; k += 1; rq[k..k + a.len()].copy_from_slice(a); k += a.len(); }
    ok("two lock requests wait", call_async(&rq[..k], qa, 1).is_ok() && call_async(&rq[..k], qa, 2).is_ok() && chan_wait(&[qb], 300) == Err(Errno::Again));
    ok("a waiting request is withdrawn", call_cancel(qa, 1).is_ok());
    ok("withdrawing it again finds nothing", call_cancel(qa, 1) == Err(Errno::NoEnt));
    ok("an unknown tag finds nothing", call_cancel(qa, 77) == Err(Errno::NoEnt));
    let _ = chan_write(h5, b"go", &[]);
    let mut ans = [0u8; 600];
    let first = if chan_wait(&[qb], 5000).is_ok() { chan_read(qb, &mut ans, &mut []).map(|r| (r.0, ans[0])) } else { Err(Errno::Again) };
    ok("only the other one is answered", first.is_ok_and(|(n, tag)| tag == 2 && ans[..n].ends_with(b"ok\n")) && chan_wait(&[qb], 300) == Err(Errno::Again));
    ok("an answered request cannot be withdrawn", call_cancel(qa, 2) == Err(Errno::NoEnt));
    let _ = wait(k5);
    let _ = flock(fp, "un", None);
    let Some((k4, h4)) = kid(b'x', fp) else { return 5 };
    let _ = report(h4);
    ok("an exclusive lock elsewhere refuses ours", flock(fp, "sh", Some(0)) == Err(Errno::Again));
    let _ = wait(k4);
    ok("a process's locks go when it ends", flock(fp, "sh", Some(2000)).is_ok());
    let _ = flock(fp, "un", None);
    // Exclusive locks and writable mappings must not coexist, even for the same PID.
    let mp = dir.with(b"/map-lock.txt");
    let mp = mp.s();
    let _ = request(0x16, &[mp.as_bytes(), b"mapped"]);
    ok("exclusive lock before mmap", flock(mp, "ex", Some(0)).is_ok());
    let blocked = mmap_file_shared(mp, 4096, true, false);
    ok("exclusive owner cannot map shared writable", blocked == Err(Errno::Again));
    if let Ok(p) = blocked { let _ = munmap(p, 4096); }
    let blocked = mmap_file_writeback(mp, 4096);
    ok("exclusive owner cannot map writeback", blocked == Err(Errno::Again));
    if let Ok(p) = blocked { let _ = munmap(p, 4096); }
    let ro = mmap_file_shared(mp, 4096, false, false);
    ok("exclusive owner can map shared read only", ro.is_ok_and(|p| munmap(p, 4096).is_ok()));
    let private = mmap_file(mp, 4096, true);
    ok("exclusive owner can map private copy", private.is_ok_and(|p| munmap(p, 4096).is_ok()));
    let _ = flock(mp, "un", None);
    let Ok(p) = mmap_file_shared(mp, 4096, true, false) else { return 7 };
    ok("shared writable mmap blocks exclusive lock", flock(mp, "ex", Some(0)) == Err(Errno::Again));
    ok("shared writable mmap allows shared lock", flock(mp, "sh", Some(0)).is_ok());
    let _ = flock(mp, "un", None);
    unsafe { p.write_volatile(b'M'); }
    // Even a read-only shared map would keep this writer's cache object
    // alive, delaying writeback and the exclusive request.
    let Ok((qa, qb)) = chan_create() else { return 9 };
    let mut rq = [0u8; 300];
    let mut k = 0;
    rq[k] = CALL_FLOCK; k += 1;
    for a in [mp.as_bytes(), b"ex", b"5000"] { rq[k] = 0; k += 1; rq[k..k + a.len()].copy_from_slice(a); k += a.len(); }
    ok("exclusive request waits for shared writable mapping", call_async(&rq[..k], qa, 1).is_ok() && chan_wait(&[qb], 250) == Err(Errno::Again));
    let blocked = mmap_file_shared(mp, 4096, false, false);
    ok("exclusive waiter stops read only reattach to dirty mapping", blocked == Err(Errno::Again));
    if let Ok(p) = blocked { let _ = munmap(p, 4096); }
    let detached = munmap(p, 4096).is_ok();
    let mut ans = [0u8; 600];
    let granted = chan_wait(&[qb], 5000).is_ok() && chan_read(qb, &mut ans, &mut []).is_ok_and(|(n, _)| ans[0] == 1 && ans[..n].ends_with(b"ok\n"));
    ok("exclusive lock waits for implicit writeback", detached && granted);
    let _ = flock(mp, "un", None);
    let Ok(p) = mmap_file_writeback(mp, 4096) else { return 8 };
    ok("implicit writeback retained bytes", unsafe { p.read_volatile() } == b'M');
    ok("explicit writeback mmap blocks exclusive lock", flock(mp, "ex", Some(0)) == Err(Errno::Again));
    // The waiter stops new writable mmap calls but does not stop this mapping's msync.
    let Ok((qa, qb)) = chan_create() else { return 9 };
    let mut rq = [0u8; 300];
    let mut k = 0;
    rq[k] = CALL_FLOCK; k += 1;
    for a in [mp.as_bytes(), b"ex", b"5000"] { rq[k] = 0; k += 1; rq[k..k + a.len()].copy_from_slice(a); k += a.len(); }
    ok("exclusive request waits for explicit mapping", call_async(&rq[..k], qa, 1).is_ok() && chan_wait(&[qb], 250) == Err(Errno::Again));
    let blocked = mmap_file_shared(mp, 4096, true, false);
    ok("exclusive waiter stops new writable mmap", blocked == Err(Errno::Again));
    if let Ok(p) = blocked { let _ = munmap(p, 4096); }
    unsafe { p.write_volatile(b'E'); }
    ok("existing mapping can sync before exclusive grant", msync(p).is_ok());
    let detached = munmap(p, 4096).is_ok();
    let mut ans = [0u8; 600];
    let granted = chan_wait(&[qb], 5000).is_ok() && chan_read(qb, &mut ans, &mut []).is_ok_and(|(n, _)| ans[0] == 1 && ans[..n].ends_with(b"ok\n"));
    ok("exclusive waiter granted after last mapping", detached && granted);
    let _ = flock(mp, "un", None);
    let _ = request(0x18, &[mp.as_bytes()]);
    // A queued call must not retain access after its caller tightens its path limits.
    let held = flock(fp, "ex", Some(0)).is_ok();
    let Some((kv, hv)) = kid(b'v', fp) else { return 14 };
    let rep = report(hv);
    ok("waiting caller narrowed its veil", held && rep[0] == 1 && rep[1] == 1);
    let _ = flock(fp, "un", None);
    ok("veiled waiter was denied at grant", report(hv)[0] == 1);
    ok("denied waiter did not retain a lock", flock(fp, "ex", Some(0)).is_ok());
    let _ = flock(fp, "un", None);
    let _ = chan_write(hv, b"go", &[]);
    let _ = wait(kv);
    let Some((ku, hu)) = kid(b'u', fp) else { return 15 };
    let rep = report(hu);
    ok("owner may unlock after tightening veil", rep[0] == 1 && rep[1] == 1 && rep[2] == 1);
    let _ = wait(ku);
    say("locktest: done\n");
    0
}
