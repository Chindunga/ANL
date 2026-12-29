//! What the scheduler hands to the kernel task about memory and programs, since it takes the file system: mapped
//! files, programs starting programs, and pages going to and from the swap area.
use super::*;
use proc::{sysabi::Errno, FileOp, Filed, SwapOp};

/// The kernel task's part of memory: files mapped by programs, programs started by programs, and the swap area.
pub(crate) fn pass(s: &mut Sess, files: &mut aush::files::Files, locks: &fslock::Locks<proc::CallReq>) {
    let now = arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed);
    if now >= WRITEBACK_RETRY.load(core::sync::atomic::Ordering::Relaxed) { let _ = flush_writebacks(s, locks); }
    for h in filemap::take_let_go() {
        s.fs.release(h);
        if TEST_SERIAL { serial::write_line(&format!("mmap: a file is let go of; {} still held", s.fs.root.held().0)); }
    }
    programs(s, files, locks);
    proc::serve_swap(&mut |op| swap_area(s, op));
}

/// Programs starting programs, and what else takes the file system or time (`proc::serve_memory`).
pub(crate) fn programs(s: &mut Sess, files: &mut aush::files::Files, locks: &fslock::Locks<proc::CallReq>) { proc::serve_memory(&mut start, &mut |pid, path, uid, _user, op| file(s, files, locks, pid, path, uid, op)); }

/// Between the kernel loop's slow phases: the pages on disk that programs began to wait for meanwhile.
pub(crate) fn pageins(s: &mut Sess) { proc::serve_pageins(false, &mut |op| swap_area(s, op)); }

/// Retry transient writeback failures no faster than once per second during the main loop.
/// Suspend and orderly shutdown can invoke the barrier immediately.
static WRITEBACK_RETRY: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Only the BSP mutates files and takes these snapshots. Keep every pending entry visible until
/// its write AND storage sync succeeds. Recheck the current account and write permission; never
/// recreate a file that was removed or write to it after access was revoked.
pub(crate) fn flush_writebacks(s: &mut Sess, locks: &fslock::Locks<proc::CallReq>) -> bool {
    use aurafs::FsError;
    use core::sync::atomic::Ordering::Relaxed;
    for id in shm::pending_writebacks() {
        let Some((path, uid, data)) = shm::writeback(id) else { continue };
        // The admission rules exclude this overlap. Keep the dirty copy if
        // an unexpected conflict nevertheless exists, including on shutdown
        // or suspend. No pending writeback has a live user PID to exempt.
        if locks.has_exclusive(&path) {
            serial::write_line(&format!("[warn] pcache: deferred {}: exclusive lock", path));
            continue;
        }
        let Some(acc) = s.accounts.iter().find(|a| a.uid == uid).cloned() else {
            serial::write_line(&format!("[warn] pcache: discarded {}: writer account is gone", path));
            shm::finish_writeback(id);
            continue;
        };
        let cred = Cred { uid: acc.uid, admin: acc.admin };
        let access = if s.mac_allows(&cred, &path, false) { s.fs.check_write(&cred, &path) } else { Err(FsError::Denied) };
        match access {
            Err(e @ (FsError::Denied | FsError::NotFound | FsError::NotDir | FsError::IsDir)) => {
                serial::write_line(&format!("[warn] pcache: discarded {}: {}", path, e.as_str()));
                shm::finish_writeback(id);
                continue;
            }
            Err(e) => {
                serial::write_line(&format!("[warn] pcache: retrying {} after {}", path, e.as_str()));
                continue;
            }
            Ok(()) => {}
        }
        let result = if crate::faultinj::fail(crate::faultinj::Point::CacheWrite) { Err(FsError::Io) }
            else { s.fs.write_start(&cred, &path, &data).and_then(|_| s.fs.sync_all()) };
        match result {
            Ok(()) => {
                shm::finish_writeback(id);
                if TEST_SERIAL { serial::write_line(&format!("pcache: wrote {} bytes back to {} as uid {}: ok", data.len(), path, uid)); }
            }
            Err(e) => serial::write_line(&format!("[warn] pcache: retrying {} after {}", path, e.as_str())),
        }
    }
    let clear = shm::pending_writebacks().is_empty();
    WRITEBACK_RETRY.store(if clear { 0 } else { arch::idt::TICKS.load(Relaxed).saturating_add(100) }, Relaxed);
    clear
}

/// Starts a program for another one (`SYS_SPAWN`): from a file it named, a port daemon for initd, or a built-in one.
fn start(name: &str, file: Option<&[u8]>, uid: u32, user: &str) -> Result<u32, Errno> {
    if let Some(image) = file {
        // A program or package file: signed by the build key, under its own name.
        let pid = start_image_as(name, image, uid, user, true).map_err(|e| if e.contains("refused") { Errno::Acces } else { Errno::NoMem })?;
        serial::write_line(&format!("proc: spawned {} pid {} uid {} (from a file, by a program)", name, pid, uid));
        return Ok(pid);
    }
    // A port daemon, for initd (`proc` let only initd through): its own account, sandbox and port.
    let daemon: Option<(&str, u32, fn() -> Result<u32, String>)> = match name {
        "acpid" => Some(("acpi", acpisvc::ACPI_UID, acpisvc::spawn_for_init)),
        "netd" => Some(("net", drivers::stack::NET_UID, drivers::stack::spawn_for_init)),
        "soundd" => Some(("sound", soundport::SOUND_UID, soundport::spawn_for_init)),
        "speechd" => Some(("speech", speechport::SPEECH_UID, speechport::spawn_for_init)),
        "printd" => Some(("print", printport::PRINT_UID, printport::spawn_for_init)),
        "timed" => Some(("time", timeport::TIME_UID, timeport::spawn_for_init)),
        "updaterd" => Some(("update", updateport::UPDATE_UID, updateport::spawn_for_init)),
        "powerd" => Some(("power", pwrport::POWER_UID, pwrport::spawn_for_init)),
        _ => None,
    };
    if let Some((tag, uid, spawn)) = daemon {
        let pid = spawn().map_err(|e| { serial::write_line(&format!("[warn] {}: initd could not start {}: {}", tag, name, e)); Errno::NoMem })?;
        serial::write_line(&format!("proc: spawned {} pid {} uid {} (by initd)", name, pid, uid));
        return Ok(pid);
    }
    if let Some(uid) = name.strip_prefix("agentd-") { return agents::start(uid); }
    let Some((_, img)) = PROGRAMS.iter().find(|(n, _)| *n == name) else { return Err(Errno::Srch) };
    let pid = proc::spawn_held(name, verified(name, img).map_err(|_| Errno::Acces)?, uid, user).map_err(|_| Errno::NoMem)?;
    serial::write_line(&format!("proc: spawned {} pid {} uid {} (by a program)", name, pid, uid));
    Ok(pid)
}

/// mmap of a file: the same rules as `read` for an app (its own data folders always), then the file
/// system's own access check for the user. msync: the rules of `put`, then the file system's write check.
/// spawn of a file: built-in programs may start any file the user can read; an app still needs the right to read it.
fn file(s: &mut Sess, files: &mut aush::files::Files, locks: &fslock::Locks<proc::CallReq>, pid: u32, path: &str, uid: u32, op: FileOp) -> Result<Filed, Errno> {
    let Some(acc) = s.accounts.iter().find(|a| a.uid == uid).cloned() else { return Err(Errno::Acces) };
    if !path.starts_with('/') || path.contains("..") { return Err(Errno::Inval); }
    if let Some(v) = proc::veil_of(pid) {
        let mode = if matches!(op, FileOp::Write(_, _) | FileOp::MapWrite | FileOp::MapWriteback) { apppkg::VEIL_READ | apppkg::VEIL_WRITE } else { apppkg::VEIL_READ };
        if !v.allows(&aurafs::normalize("/", path), mode) { serial::write_line(&format!("[deny] pid {}: {} is outside its limits", pid, path)); return Err(Errno::Acces); }
    }
    let (app, declared) = proc::app_of(pid).unwrap_or_default();
    let (effective, blocked) = s.app_access(uid, &app, declared);
    let caller = apppkg::Caller { app: &app, home: &acc.home, declared: apppkg::Perms(declared), effective, blocked };
    let resolve = |p: &str| String::from(p);
    let call = if matches!(op, FileOp::Write(_, _) | FileOp::MapWrite | FileOp::MapWriteback) { aush::calls::PUT } else { aush::calls::READ };
    let exempt = matches!(op, FileOp::Exec) && !proc::is_app(pid);
    if !exempt && apppkg::check(&caller, call, &[path], &resolve) != apppkg::Verdict::Allow { return Err(Errno::Perm); }
    let cred = Cred { uid: acc.uid, admin: acc.admin };
    if !s.mac_allows(&cred, path, false) {
        let saved = core::mem::replace(&mut s.me, acc.clone());
        s.audit_denial(None, &format!("pid {}: {} is above this account's clearance", pid, path));
        s.me = saved;
        return Err(Errno::Acces);
    }
    // Shared writable pages can change without a file-service call, and
    // explicit writebacks can outlive a caller's original admission.
    // Reject new writable mappings even for the lock owner and while an
    // exclusive waiter is queued; let already admitted writebacks drain
    // ahead of waiting (not held) exclusive locks.
    let lock_path = aurafs::normalize("/", path);
    if (matches!(op, FileOp::MapWrite | FileOp::MapWriteback) && locks.blocks_mapping(&lock_path))
        || (matches!(op, FileOp::Write(_, _)) && locks.has_exclusive(&lock_path)) { return Err(Errno::Again); }
    // A read-only shared map may prolong the lifetime of an object that had
    // a writable mapping, or move a dirty pending entry back into the live
    // cache. Do not let readers prolong that blocker for an exclusive waiter.
    // Ordinary read-only maps remain admissible with an exclusive lock when
    // no writable mapping or pending writeback is outstanding.
    if matches!(op, FileOp::MapShared) && locks.blocks_mapping(&lock_path)
        && s.fs.writable_mapping_lock_domain(&lock_path) { return Err(Errno::Again); }
    if s.fs.stat(&cred, path).is_ok() {
        // What the program has read may not go where fewer people may read it, and this is a way in and out like open files.
        let (saved, at) = (core::mem::replace(&mut s.me, acc.clone()), aurafs::normalize("/", path));
        let r = match op {
            FileOp::Exec => Ok(()),
            FileOp::Map | FileOp::MapShared | FileOp::MapParts => s.may_read(files, pid, &at),
            FileOp::MapWrite | FileOp::MapWriteback => s.maps(files, pid, &at),
            FileOp::Write(_, _) => s.may_store(files, pid, &at),
        };
        s.me = saved;
        if let Err(why) = r { serial::write_line(&format!("[deny] pid {}: {}", pid, why)); return Err(Errno::Acces); }
    }
    let fs_err = |e: aurafs::FsError| match e { aurafs::FsError::Denied | aurafs::FsError::ReadOnly => Errno::Acces, aurafs::FsError::NotFound => Errno::NoEnt,
        aurafs::FsError::Quota | aurafs::FsError::NoSpace => Errno::NoSpc, aurafs::FsError::TooLarge => Errno::TooBig,
        aurafs::FsError::NoMemory => Errno::NoMem, aurafs::FsError::Io => Errno::Again, aurafs::FsError::Unsupported => Errno::NoSys, _ => Errno::Inval };
    if matches!(op, FileOp::MapParts) && s.fs.stat(&cred, path).map_err(fs_err)?.size >= aush::files::IN_PARTS_FROM {
        match s.fs.hold(&cred, path) {
            Ok(h) => return Ok(Filed::Held(filemap::HeldFile::new(h))),
            // Only as a whole.
            Err(aurafs::FsError::Unsupported) => {}
            Err(e) => return Err(fs_err(e)),
        }
    }
    if let FileOp::Write(data, binding) = op {
        s.fs.verify_writeback(&cred, path, binding).map_err(fs_err)?;
        // The mapped bytes replace the start of the file; anything after them stays.
        s.fs.read_first(&cred, path, 0).map_err(fs_err)?;
        s.fs.write_start(&cred, path, data).map_err(fs_err)?;
        s.fs.sync_all().map_err(fs_err)?;
        return Ok(Filed::Bytes(Vec::new(), None));
    }
    if matches!(op, FileOp::MapShared | FileOp::MapWrite | FileOp::MapWriteback) && !s.fs.mapping_supported(path) { return Err(Errno::NoSys); }
    if matches!(op, FileOp::MapWrite | FileOp::MapWriteback) { s.fs.check_write(&cred, path).map_err(fs_err)?; }
    let most = if matches!(op, FileOp::Exec) { proc::sysabi::SPAWN_FILE_MAX as usize } else { aurafs::WHOLE_MAX as usize };
    let bytes = s.fs.read_small(&cred, path, most).map_err(fs_err)?;
    let binding = if matches!(op, FileOp::MapWriteback) { Some(s.fs.bind_writeback(&cred, path).map_err(fs_err)?) } else { None };
    Ok(Filed::Bytes(bytes, binding))
}

/// The swap area: sealed cluster files under /var/swap on the root volume, or a swap partition when the kernel claimed
/// one. Files left from an earlier boot are removed first.
/// Pages of files that programs have mapped are read here as well.
fn swap_area(s: &mut Sess, op: SwapOp) -> Result<Vec<u8>, ()> {
    if let SwapOp::Part(file, off, len) = op { return s.fs.held_read(file.held().ok_or(())?, off, len).map_err(|_| ()); }
    // A swap partition, when the kernel claimed one, takes the place of the files.
    if let Some(sp) = s.host.swap.as_mut() {
        return match op {
            SwapOp::Write(id, data) => sp.write(id, data).map(|_| Vec::new()),
            SwapOp::Read(id) => sp.read(id),
            SwapOp::Delete(id) => { sp.delete(id); Ok(Vec::new()) }
            SwapOp::Part(..) => Err(()),
        };
    }
    static READY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    let fs = &mut s.fs;
    let kernel = Cred::KERNEL;
    if !READY.swap(true, core::sync::atomic::Ordering::Relaxed) {
        let _ = fs.make_dir(&kernel, "/var");
        let _ = fs.make_dir(&kernel, "/var/swap");
        if let Ok(old) = fs.list(&kernel, "/var/swap") { for e in old { let _ = fs.remove(&kernel, &format!("/var/swap/{}", e.name)); } }
    }
    match op {
        SwapOp::Write(id, data) => {
            let u = fs.root.usage();
            if u.free_blocks * (aurafs::BLOCK as u64) < data.len() as u64 + (6 << 20) { return Err(()); }
            fs.write_file(&kernel, &format!("/var/swap/c{}", id), data, false).map(|_| Vec::new()).map_err(|_| ())
        }
        SwapOp::Read(id) => fs.read_file(&kernel, &format!("/var/swap/c{}", id)).map_err(|_| ()),
        SwapOp::Delete(id) => fs.remove(&kernel, &format!("/var/swap/c{}", id)).map(|_| Vec::new()).map_err(|_| ()),
        SwapOp::Part(..) => Err(()),
    }
}
