//! `aurora_rt`: the user-mode runtime for AuroraOS programs.
//!
//! Programs run in ring 3 inside their own address space and talk to the
//! kernel only through `int 0x80`. Call [`console_abi`] before relying on
//! versioned console facilities. Legacy programs can keep their syscall numbers.
#![no_std]

#[path = "../../abi/console.rs"]
mod abi;
pub use abi::*;

/// System-call table, error numbers and limits (ABI 1.1).
#[path = "../../abi/syscall.rs"]
pub mod sysabi;
/// The kernel and the media decoder process.
#[path = "../../abi/mediaipc.rs"]
pub mod mediaipc;

#[path = "../../abi/netipc.rs"]
pub mod netipc;
/// The kernel and the desktop process.
#[path = "../../abi/deskipc.rs"]
pub mod deskipc;
/// The kernel and the speech daemon.
#[path = "../../abi/speechipc.rs"]
pub mod speechipc;
/// Programs that play sound, and the sound daemon.
#[path = "../../abi/soundipc.rs"]
pub mod soundipc;
pub mod pdf;
#[path = "../../abi/gpuipc.rs"]
pub mod gpuipc;
pub mod gpu;
pub mod sound;
#[path = "../../abi/printipc.rs"]
pub mod printipc;
#[path = "../../abi/timeipc.rs"]
pub mod timeipc;
#[path = "../../abi/updateipc.rs"]
pub mod updateipc;
#[path = "../../abi/pdfipc.rs"]
pub mod pdfipc;
use sysabi::Errno;

fn checked(r: u64) -> Result<u64, Errno> {
    if sysabi::is_error(r) { Err(Errno::from_ret(r).unwrap_or(Errno::Inval)) } else { Ok(r) }
}
/// User id of the caller (0 is the administrator).
pub fn uid() -> u64 { syscall(sysabi::SYS_GETID, sysabi::ID_UID, 0) }
/// Real, effective and saved user ids (ABI 1.9).
pub fn ids() -> (u32, u32, u32) {
    (syscall(sysabi::SYS_GETID, sysabi::ID_RUID, 0) as u32, uid() as u32, syscall(sysabi::SYS_GETID, sysabi::ID_SUID, 0) as u32)
}
/// Switches the effective user id (to one already held, or with admin rights to any account).
pub fn set_effective_uid(uid: u32) -> Result<(), Errno> { checked(syscall(sysabi::SYS_SETUID, sysabi::SETUID_EFFECTIVE, uid as u64)).map(|_| ()) }
/// Sets real, effective and saved ids to `uid`, giving the others up for good.
pub fn setuid(uid: u32) -> Result<(), Errno> { checked(syscall(sysabi::SYS_SETUID, sysabi::SETUID_ALL, uid as u64)).map(|_| ()) }
/// Asks the person at the screen for admin rights; waits for the answer (ABI 1.9 `CALL_ELEVATE`).
pub fn elevate(reason: &str) -> Result<(), Errno> { file_request(sysabi::CALL_ELEVATE, &[reason.as_bytes()]) }
/// Seconds since 1970 from the real-time clock, advanced by the kernel timer.
pub fn unix_time() -> u64 { syscall(sysabi::SYS_CLOCK, sysabi::CLOCK_UNIX_S, 0) }
/// Maps `pages` zeroed 4 KiB pages and returns their address.
pub fn mem_grow(pages: u64) -> Result<*mut u8, Errno> { checked(syscall(sysabi::SYS_MEM_GROW, pages, 0)).map(|a| a as *mut u8) }
/// (anonymous pages, all mapped pages).
pub fn mem_info() -> (u64, u64) { let r = syscall(sysabi::SYS_MEM_INFO, 0, 0); (r >> 32, r & 0xFFFF_FFFF) }
/// Queues a message of up to `sysabi::MSG_MAX` bytes for process `to`.
pub fn msg_send(to: u32, data: &[u8]) -> Result<(), Errno> {
    checked(syscall4(sysabi::SYS_MSG_SEND, to as u64, data.as_ptr() as u64, data.len() as u64, 0)).map(|_| ())
}
/// For a GPU worker: wakes the display driver, which looks into the worker's box (`abi/gpubox.rs`).
pub fn gpu_kick() -> Result<(), Errno> { checked(syscall(sysabi::SYS_GPU_KICK, 0, 0)).map(|_| ()) }
/// Takes the oldest queued message into `buf`: (sender pid, payload length).
pub fn msg_recv(buf: &mut [u8]) -> Result<(u32, usize), Errno> { msg_recv_wait(buf, 0) }
/// Like [`msg_recv`] but waits up to `ms` milliseconds (`sysabi::MSG_FOREVER` for no limit); `Err(Again)` on timeout.
pub fn msg_recv_wait(buf: &mut [u8], ms: u64) -> Result<(u32, usize), Errno> {
    let n = checked(syscall4(sysabi::SYS_MSG_RECV, buf.as_mut_ptr() as u64, buf.len() as u64, ms, 0))? as usize;
    Ok((u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]), n - 4))
}
/// A request to the power daemon (ABI 1.10): returns its ticket (0 for `POWER_ACK`).
pub fn power_call(op: u64, a: u64, b: u64, name: &str) -> Result<u64, Errno> {
    let mut n = [0u8; 32];
    let k = name.len().min(31);
    n[..k].copy_from_slice(&name.as_bytes()[..k]);
    checked(syscall4(sysabi::SYS_POWER, op, a, b, n.as_ptr() as u64))
}
/// Waits up to `ms` for the answer to `ticket`.
pub fn power_result(ticket: u64, ms: u64) -> Result<u64, Errno> {
    let t0 = uptime_ms();
    loop {
        match checked(syscall4(sysabi::SYS_POWER, sysabi::POWER_RESULT, ticket, 0, 0)) {
            Err(Errno::Again) if uptime_ms().saturating_sub(t0) < ms => sleep(2),
            r => return r,
        }
    }
}
/// Holds an assertion (`POWER_KIND_*`, timeout in ms or 0) until released or the process ends; returns its id.
pub fn power_assert(kind: u64, timeout_ms: u64, name: &str) -> Result<u64, Errno> {
    power_result(power_call(sysabi::POWER_ASSERT, kind, timeout_ms, name)?, 5_000)
}
pub fn power_release(id: u64) -> Result<(), Errno> { power_result(power_call(sysabi::POWER_RELEASE, id, 0, "")?, 5_000).map(|_| ()) }
/// Registers for sleep and wake notices: messages from pid 0, `P`, the phase, then the sequence number (u64).
pub fn power_hook(on: bool) -> Result<(), Errno> { power_result(power_call(sysabi::POWER_HOOK, on as u64, 0, "")?, 5_000).map(|_| ()) }
/// Acknowledges the sleep notice with sequence number `seq` (after quiescing).
pub fn power_ack(seq: u64) -> Result<(), Errno> { power_call(sysabi::POWER_ACK, seq, 0, "").map(|_| ()) }
/// The power daemon's status text; returns its length in `buf`.
pub fn power_status(buf: &mut [u8]) -> Result<usize, Errno> {
    checked(syscall4(sysabi::SYS_POWER, sysabi::POWER_STATUS, buf.as_mut_ptr() as u64, buf.len() as u64, 0)).map(|n| n as usize)
}
/// Fills `buf` (up to 256 bytes) from the CPU hardware random generator.
pub fn random(buf: &mut [u8]) -> Result<(), Errno> { checked(syscall(sysabi::SYS_GETRANDOM, buf.as_mut_ptr() as u64, buf.len() as u64)).map(|_| ()) }
/// Ends process `pid` (same user, or any user process for the admin).
pub fn kill(pid: u32) -> Result<(), Errno> { checked(syscall(sysabi::SYS_KILL, pid as u64, 0)).map(|_| ()) }
/// Starts the signed system program `name` as a child (same user); returns its pid.
pub fn spawn(name: &str) -> Result<u32, Errno> { checked(syscall4(sysabi::SYS_SPAWN, name.as_ptr() as u64, name.len() as u64, 0, 0)).map(|p| p as u32) }
/// Starts a signed program or package file by absolute path, read with this process's rights (ABI 1.5).
pub fn spawn_path(path: &str) -> Result<u32, Errno> { checked(syscall4(sysabi::SYS_SPAWN, path.as_ptr() as u64, path.len() as u64, sysabi::SPAWN_PATH, 0)).map(|p| p as u32) }
/// Starts a signed system program and moves handle `h` into it as its handle 0 (ABI 1.6 `SPAWN_HANDLE`).
/// Starts a signed system program with an argument and environment block (ABI 1.13; see [`arg_block`]).
pub fn spawn_with_args(name: &str, block: &[u8]) -> Result<u32, Errno> {
    checked(syscall6(sysabi::SYS_SPAWN, name.as_ptr() as u64, name.len() as u64, sysabi::SPAWN_ARGS, 0, block.as_ptr() as u64, block.len() as u64)).map(|p| p as u32)
}
/// Replaces this program with the signed program `name`, passing `block` as its arguments (ABI 1.13).
/// Returns only on failure; the process keeps its pid, handles and limits.
pub fn exec_with_args(name: &str, block: &[u8]) -> Errno {
    let r = syscall6(sysabi::SYS_EXEC, name.as_ptr() as u64, name.len() as u64, sysabi::SPAWN_ARGS, 0, block.as_ptr() as u64, block.len() as u64);
    Errno::from_ret(r).unwrap_or(Errno::Inval)
}
/// Copies this program's argument and environment block into `buf`; returns the part that fit.
pub fn args_into(buf: &mut [u8]) -> &[u8] {
    let n = syscall(sysabi::SYS_ARGS, buf.as_mut_ptr() as u64, buf.len() as u64);
    if sysabi::is_error(n) { &[] } else { &buf[..(n as usize).min(buf.len())] }
}
/// Splits a block into its arguments and its environment entries (`NAME=value`).
pub fn arg_block(block: &[u8]) -> (impl Iterator<Item = &str>, impl Iterator<Item = &str>) {
    // The arguments end at the first empty entry (a NUL at the start or right after another NUL).
    let mut cut = block.len();
    let mut start = 0;
    for (i, b) in block.iter().enumerate() {
        if *b == 0 { if i == start { cut = i; break; } start = i + 1; }
    }
    fn entries(b: &[u8]) -> impl Iterator<Item = &str> { b.split(|c| *c == 0).filter(|p| !p.is_empty()).map(|p| core::str::from_utf8(p).unwrap_or("?")) }
    let env = if cut < block.len() { &block[cut + 1..] } else { &[][..] };
    (entries(&block[..cut]), entries(env))
}
/// Starts a signed system program stopped (ABI 1.19 `SPAWN_STOPPED`): set its [`limit`]s, then `SIGCONT` starts it.
pub fn spawn_stopped(name: &str) -> Result<u32, Errno> { checked(syscall4(sysabi::SYS_SPAWN, name.as_ptr() as u64, name.len() as u64, sysabi::SPAWN_STOPPED, 0)).map(|p| p as u32) }
/// Lowers a resource limit of this process (`pid` 0) or of an own child (ABI 1.19): `sysabi::LIMIT_CPU` seconds,
/// `LIMIT_MEMORY` pages, `LIMIT_CALLS` groups. Returns the limit in force.
pub fn limit(pid: u32, kind: u64, value: u64) -> Result<u64, Errno> { checked(syscall4(sysabi::SYS_LIMIT, pid as u64, kind, value, 0)) }
pub fn spawn_with_handle(name: &str, h: u32) -> Result<u32, Errno> { checked(syscall4(sysabi::SYS_SPAWN, name.as_ptr() as u64, name.len() as u64, sysabi::SPAWN_HANDLE, h as u64)).map(|p| p as u32) }
/// Makes a channel (ABI 1.6); returns its two endpoint handles.
pub fn chan_create() -> Result<(u32, u32), Errno> {
    let mut out = [0u32; 2];
    checked(syscall(sysabi::SYS_CHAN_CREATE, out.as_mut_ptr() as u64, 0)).map(|_| (out[0], out[1]))
}
/// Sends `data` (up to 4096 bytes) and moves the handles `hs` (up to 4) to the other end.
pub fn chan_write(h: u32, data: &[u8], hs: &[u32]) -> Result<(), Errno> {
    checked(syscall6(sysabi::SYS_CHAN_WRITE, h as u64, data.as_ptr() as u64, data.len() as u64, hs.as_ptr() as u64, hs.len() as u64, 0)).map(|_| ())
}
/// Takes the next message: (bytes, handles received into `hs`). `Again` when empty, `Pipe` when the other end is gone.
pub fn chan_read(h: u32, buf: &mut [u8], hs: &mut [u32]) -> Result<(usize, usize), Errno> {
    let r = checked(syscall6(sysabi::SYS_CHAN_READ, h as u64, buf.as_mut_ptr() as u64, buf.len() as u64, hs.as_mut_ptr() as u64, hs.len() as u64, 0))?;
    Ok(((r & 0xFFFF_FFFF) as usize, (r >> 32) as usize))
}
/// Waits until one of `hs` (handles, or `sysabi::WAIT_MAILBOX`) has something; returns its index. `Again` after `ms`.
pub fn chan_wait(hs: &[u32], ms: u64) -> Result<usize, Errno> { checked(syscall4(sysabi::SYS_CHAN_WAIT, hs.as_ptr() as u64, hs.len() as u64, ms, 0)).map(|i| i as usize) }
/// Closes a handle.
pub fn handle_close(h: u32) -> Result<(), Errno> { checked(syscall(sysabi::SYS_HANDLE_CLOSE, h as u64, 0)).map(|_| ()) }
/// Makes a pipe (ABI 1.7); returns (read handle, write handle).
pub fn pipe() -> Result<(u32, u32), Errno> {
    let mut out = [0u32; 2];
    checked(syscall(sysabi::SYS_PIPE_CREATE, out.as_mut_ptr() as u64, 0)).map(|_| (out[0], out[1]))
}
/// Writes bytes to a pipe or socket connection; returns how many it took (`Again` when it is full).
pub fn stream_write(h: u32, data: &[u8]) -> Result<usize, Errno> {
    checked(syscall6(sysabi::SYS_CHAN_WRITE, h as u64, data.as_ptr() as u64, data.len() as u64, 0, 0, 0)).map(|n| n as usize)
}
/// Writes all of `data`, waiting for room as needed (up to `ms` each time).
pub fn stream_write_all(h: u32, mut data: &[u8], ms: u64) -> Result<(), Errno> {
    while !data.is_empty() {
        match stream_write(h, data) {
            Ok(n) => data = &data[n..],
            Err(Errno::Again) => { chan_wait(&[h], ms)?; }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
/// Reads the bytes waiting on a pipe or socket connection, up to `buf`'s length. `Again` when there are none,
/// `Pipe` when none are left and the writer is gone.
pub fn stream_read(h: u32, buf: &mut [u8]) -> Result<usize, Errno> { chan_read(h, buf, &mut []).map(|(n, _)| n) }
/// Makes a local socket listener named `name` (ABI 1.7); `public` lets every user connect.
pub fn sock_listen(name: &str, public: bool) -> Result<u32, Errno> {
    checked(syscall4(sysabi::SYS_SOCK_LISTEN, name.as_ptr() as u64, name.len() as u64, if public { sysabi::SOCK_PUBLIC } else { 0 }, 0)).map(|h| h as u32)
}
/// Connects to the listener `name`; returns the handle of a two-way byte stream.
pub fn sock_connect(name: &str) -> Result<u32, Errno> {
    checked(syscall(sysabi::SYS_SOCK_CONNECT, name.as_ptr() as u64, name.len() as u64)).map(|h| h as u32)
}
/// System-call filter (ABI 1.7): keep only the `sysabi::ALLOW_*` groups in `allow`; with `kill`, a refused call
/// ends the process. The set only shrinks; returns the one in force.
pub fn restrict(allow: u32, kill: bool) -> Result<u32, Errno> {
    checked(syscall(sysabi::SYS_RESTRICT, allow as u64, if kill { sysabi::RESTRICT_KILL } else { 0 })).map(|a| a as u32)
}
/// Path limits (ABI 1.8): from the first path named, only the named paths can be reached; `mode` is
/// `UNVEIL_READ`, `UNVEIL_WRITE`, both, or 0 to hide a part.
pub fn unveil(path: &str, mode: u64) -> Result<(), Errno> { checked(syscall4(sysabi::SYS_UNVEIL, path.as_ptr() as u64, path.len() as u64, mode, 0)).map(|_| ()) }
/// Locks the path limits: nothing more can be added or changed.
pub fn unveil_lock() -> Result<(), Errno> { checked(syscall4(sysabi::SYS_UNVEIL, 0, 0, 0, 0)).map(|_| ()) }
/// (number of paths, whether the process has limits, whether they are locked).
pub fn veil() -> (u32, bool, bool) { let v = syscall(sysabi::SYS_GETID, sysabi::ID_VEIL, 0); (v as u32, v >> 62 & 1 != 0, v >> 63 != 0) }
/// The groups of calls this process may still use, and whether a refused call ends it.
pub fn allowed() -> (u32, bool) { let v = syscall(sysabi::SYS_GETID, sysabi::ID_ALLOW, 0); (v as u32, v >> 63 != 0) }
/// Takes the next connection: (its handle, the connector's pid, the connector's uid). `Again` when none.
pub fn sock_accept(l: u32) -> Result<(u32, u32, u32), Errno> {
    let mut out = [0u32; 2];
    checked(syscall(sysabi::SYS_SOCK_ACCEPT, l as u64, out.as_mut_ptr() as u64)).map(|h| (h as u32, out[0], out[1]))
}
/// Waits for a child (`pid` 0 = any) and returns (its pid, exit code).
pub fn wait(pid: u32) -> Result<(u32, i64), Errno> { wait_flags(pid, 0) }
/// Like [`wait`] but returns `Err(Again)` when no child has finished yet.
pub fn try_wait(pid: u32) -> Result<(u32, i64), Errno> { wait_flags(pid, sysabi::WNOHANG) }
/// Sends signal `sig` to a process (ABI 1.5). `kill` is `send_signal(pid, SIGKILL)`.
pub fn send_signal(pid: u32, sig: u64) -> Result<(), Errno> { checked(syscall(sysabi::SYS_KILL, pid as u64, sig)).map(|_| ()) }
/// Sends signal `sig` to every process of group `pgid` that the caller may signal.
pub fn signal_group(pgid: u32, sig: u64) -> Result<(), Errno> { checked(syscall(sysabi::SYS_KILL, pgid as u64, sig | sysabi::KILL_GROUP)).map(|_| ()) }
/// Runs `handler(sig)` when `sig` arrives; returns the previous setting (0 default, 1 ignore, else an address).
/// A call blocked in sleep, msg_recv, futex or wait when it arrives returns `Intr` after the handler.
pub fn on_signal(sig: u64, handler: fn(u64)) -> Result<u64, Errno> {
    checked(syscall4(sysabi::SYS_SIGACTION, sig, handler as usize as u64, signal_trampoline as usize as u64, 0))
}
/// Changes the blocked signals (`SIG_BLOCK`, `SIG_UNBLOCK`, `SIG_SETMASK`); returns the old set (ABI 1.13).
pub fn sig_mask(how: u64, mask: u32) -> Result<u32, Errno> { checked(syscall(sysabi::SYS_SIGMASK, how, mask as u64)).map(|m| m as u32) }
/// Ignores `sig`, or restores its default action.
pub fn ignore_signal(sig: u64) -> Result<u64, Errno> { checked(syscall4(sysabi::SYS_SIGACTION, sig, sysabi::SIG_IGN, 0, 0)) }
pub fn default_signal(sig: u64) -> Result<u64, Errno> { checked(syscall4(sysabi::SYS_SIGACTION, sig, sysabi::SIG_DFL, 0, 0)) }
/// The kernel enters here on the program's own stack, then `sigreturn` resumes where the signal arrived.
extern "C" fn signal_trampoline(sig: u64, handler: u64, frame: u64) -> ! {
    let f: fn(u64) = unsafe { core::mem::transmute(handler as usize) };
    f(sig);
    syscall(sysabi::SYS_SIGRETURN, frame, 0);
    // Only reached if the saved frame was damaged.
    exit(102)
}
/// Process group and session (ABI 1.5).
pub fn pgid() -> u64 { syscall(sysabi::SYS_GETID, sysabi::ID_PGID, 0) }
pub fn sid() -> u64 { syscall(sysabi::SYS_GETID, sysabi::ID_SID, 0) }
pub fn set_pgid(pid: u32, pgid: u32) -> Result<(), Errno> { checked(syscall(sysabi::SYS_SETPGID, pid as u64, pgid as u64)).map(|_| ()) }
pub fn new_session() -> Result<u64, Errno> { checked(syscall(sysabi::SYS_SETSID, 0, 0)) }
/// From now on the kernel sends `exit <pid>` (from pid 0) when a child ends (ABI 1.5).
pub fn notify_exits() -> Result<(), Errno> { checked(syscall4(sysabi::SYS_WAIT, 0, 0, sysabi::WNOTIFY, 0)).map(|_| ()) }
/// Service manager only: publish the unit table that `services` shows (ABI 1.5).
pub fn svc_report(table: &[u8]) -> Result<(), Errno> { checked(syscall4(sysabi::SYS_SVC_REPORT, table.as_ptr() as u64, table.len() as u64, sysabi::SVC_TABLE, 0)).map(|_| ()) }
/// Publishes the per-unit details `services status <unit>` shows (ABI 1.19; initd only).
pub fn svc_keep(state: &[u8]) -> Result<(), Errno> { checked(syscall4(sysabi::SYS_SVC_REPORT, state.as_ptr() as u64, state.len() as u64, sysabi::SVC_KEEP, 0)).map(|_| ()) }
pub fn svc_kept(buf: &mut [u8]) -> Result<usize, Errno> { checked(syscall4(sysabi::SYS_SVC_REPORT, buf.as_mut_ptr() as u64, buf.len() as u64, sysabi::SVC_KEPT, 0)).map(|n| n as usize) }
pub fn svc_detail(text: &[u8]) -> Result<(), Errno> { checked(syscall4(sysabi::SYS_SVC_REPORT, text.as_ptr() as u64, text.len() as u64, sysabi::SVC_DETAIL, 0)).map(|_| ()) }
fn wait_flags(pid: u32, flags: u64) -> Result<(u32, i64), Errno> {
    let mut code = 0i64;
    let r = checked(syscall4(sysabi::SYS_WAIT, pid as u64, &mut code as *mut i64 as u64, flags, 0))?;
    Ok((r as u32, code))
}
/// What `wait_changes` saw happen to a child (ABI 1.13).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChildEvent { Exited(i64), Stopped(u64), Continued }
/// Waits for a child (`pid` 0 = any) to end, stop or continue; `flags` may add `WNOHANG`.
pub fn wait_changes(pid: u32, flags: u64) -> Result<(u32, ChildEvent), Errno> {
    let mut code = 0i64;
    let r = checked(syscall4(sysabi::SYS_WAIT, pid as u64, &mut code as *mut i64 as u64, flags | sysabi::WUNTRACED | sysabi::WCONTINUED, 0))?;
    let ev = match r >> 32 { 1 => ChildEvent::Stopped(code as u64), 2 => ChildEvent::Continued, _ => ChildEvent::Exited(code) };
    Ok((r as u32, ev))
}
/// Parent and thread-group (process) ids of the caller.
pub fn parent() -> u64 { syscall(sysabi::SYS_GETID, sysabi::ID_PARENT, 0) }
pub fn group() -> u64 { syscall(sysabi::SYS_GETID, sysabi::ID_GROUP, 0) }
/// Blocks while `*word == expected`, for up to `ms` milliseconds (`sysabi::WAIT_FOREVER` for no limit).
pub fn futex_wait(word: &core::sync::atomic::AtomicU32, expected: u32, ms: u64) -> Result<(), Errno> {
    checked(syscall4(sysabi::SYS_FUTEX, word as *const _ as u64, sysabi::FUTEX_WAIT, expected as u64, ms)).map(|_| ())
}
/// Wakes up to `n` threads blocked on `word`; returns how many woke.
pub fn futex_wake(word: &core::sync::atomic::AtomicU32, n: u32) -> u64 {
    syscall4(sysabi::SYS_FUTEX, word as *const _ as u64, sysabi::FUTEX_WAKE, n as u64, 0)
}
/// A lock with priority inheritance (ABI 1.13): while a thread waits for it, the owner runs at least at the
/// waiter's class, so a low-class owner is not kept off the CPU by middle-class work. Uncontended locking and
/// unlocking stay in user mode.
pub struct PiMutex { word: core::sync::atomic::AtomicU32 }
impl PiMutex {
    pub const fn new() -> Self { PiMutex { word: core::sync::atomic::AtomicU32::new(0) } }
    fn me() -> u32 { pid() as u32 & sysabi::FUTEX_TID_MASK }
    /// Takes the lock, waiting as long as it takes.
    pub fn lock(&self) { while self.lock_for(sysabi::WAIT_FOREVER).is_err() {} }
    /// Takes the lock if it is free now.
    pub fn try_lock(&self) -> bool { self.lock_for(0).is_ok() }
    /// Takes the lock, waiting up to `ms` milliseconds; `Again` when it stayed taken, `Intr` on a signal.
    pub fn lock_for(&self, ms: u64) -> Result<(), Errno> {
        use core::sync::atomic::Ordering::SeqCst;
        let me = Self::me();
        if self.word.compare_exchange(0, me, SeqCst, SeqCst).is_ok() { return Ok(()); }
        loop {
            match checked(syscall4(sysabi::SYS_FUTEX, &self.word as *const _ as u64, sysabi::FUTEX_LOCK_PI, 0, ms)) {
                Ok(0) => return Ok(()),
                Ok(_) => continue, // the owner ended without unlocking: try again
                Err(e) => return Err(e),
            }
        }
    }
    /// Releases the lock (only its owner may); a waiter of the highest class gets it next.
    pub fn unlock(&self) -> Result<(), Errno> {
        use core::sync::atomic::Ordering::SeqCst;
        let me = Self::me();
        if self.word.compare_exchange(me, 0, SeqCst, SeqCst).is_ok() { return Ok(()); }
        checked(syscall4(sysabi::SYS_FUTEX, &self.word as *const _ as u64, sysabi::FUTEX_UNLOCK_PI, 0, 0)).map(|_| ())
    }
    /// The owner's thread id (0 when free).
    pub fn owner(&self) -> u32 { self.word.load(core::sync::atomic::Ordering::SeqCst) & sysabi::FUTEX_TID_MASK }
}
/// The caller's scheduling class including what it inherits through `PiMutex` waiters.
pub fn class() -> u64 { syscall(sysabi::SYS_GETID, sysabi::ID_CLASS, 0) }
/// System-call tracing (ABI 1.14): starts or stops recording `pid`'s calls.
pub fn trace_start(pid: u32) -> Result<(), Errno> { checked(syscall4(sysabi::SYS_TRACE, sysabi::TRACE_START, pid as u64, 0, 0)).map(|_| ()) }
pub fn trace_stop(pid: u32) -> Result<(), Errno> { checked(syscall4(sysabi::SYS_TRACE, sysabi::TRACE_STOP, pid as u64, 0, 0)).map(|_| ()) }
/// Moves recorded calls of `pid` into `buf`; returns how many records it holds (`Srch` once the process ended and all were read).
pub fn trace_read(pid: u32, buf: &mut [u8]) -> Result<usize, Errno> {
    checked(syscall4(sysabi::SYS_TRACE, sysabi::TRACE_READ, pid as u64, buf.as_mut_ptr() as u64, buf.len() as u64)).map(|n| n as usize)
}
/// Reads (`OVERCOMMIT_QUERY`) or, as the admin, sets the commit policy; returns the previous (mode, ratio) (ABI 1.13).
pub fn overcommit(mode: u64, ratio: u64) -> Result<(u64, u64), Errno> { checked(syscall(sysabi::SYS_OVERCOMMIT, mode, ratio)).map(|v| (v & 0xff, v >> 8)) }
/// Reads (`shares` 0) or, as the admin, sets an account's CPU weight; returns the previous one (ABI 1.13).
pub fn cpu_shares(uid: u32, shares: u64) -> Result<u64, Errno> { checked(syscall(sysabi::SYS_CPU_SHARES, uid as u64, shares)) }
/// Sets the scheduling class (0 low, 1 normal, 2 high: admin only) of `pid` (0 = self); returns the old class.
pub fn set_priority(pid: u32, class: u64) -> Result<u64, Errno> { checked(syscall(sysabi::SYS_SETPRIO, pid as u64, class)) }
/// Sets a nice value (-20..=19); returns the old one. Lowering it needs the admin.
pub fn set_nice(pid: u32, value: i64) -> Result<i64, Errno> { checked(syscall(sysabi::SYS_NICE, pid as u64, value as u64)).map(|v| v as i64 - 20) }
pub fn nice() -> i64 { syscall(sysabi::SYS_GETID, sysabi::ID_NICE, 0) as i64 - 20 }
/// CPU ticks (10 ms) this task has run.
pub fn cpu_ticks() -> u64 { syscall(sysabi::SYS_GETID, sysabi::ID_TICKS, 0) }
/// Pins `pid` (0 = self) to one CPU, or `None` to allow any.
pub fn set_affinity(pid: u32, cpu: Option<u8>) -> Result<(), Errno> { checked(syscall(sysabi::SYS_AFFINITY, pid as u64, cpu.unwrap_or(255) as u64)).map(|_| ()) }
/// Stops the caller after `seconds` more CPU time.
pub fn cpu_limit(seconds: u64) -> Result<(), Errno> { checked(syscall(sysabi::SYS_RLIMIT_CPU, seconds, 0)).map(|_| ()) }
/// Sets this thread's FS base; thread-local data is then read relative to it.
pub fn set_tls(base: *mut u8) -> Result<(), Errno> { checked(syscall(sysabi::SYS_SET_TLS, base as u64, 0)).map(|_| ()) }
extern "C" fn thread_start(block: u64) -> ! {
    let (f, arg) = unsafe { (core::mem::transmute::<u64, fn(u64)>(*(block as *const u64)), *((block + 8) as *const u64)) };
    f(arg);
    exit(0)
}
/// Starts `f(arg)` as a thread in this process on the `size` bytes at `stack`; returns its id.
pub fn thread(f: fn(u64), arg: u64, stack: *mut u8, size: usize) -> Result<u32, Errno> {
    let block = (stack as u64 + size as u64 - 32) & !15;
    unsafe { *(block as *mut u64) = f as usize as u64; *((block + 8) as *mut u64) = arg; }
    checked(syscall4(sysabi::SYS_THREAD, thread_start as usize as u64, block, block, 0)).map(|p| p as u32)
}

/// Maps `len` bytes (rounded up to pages) of zero-filled memory that is filled in when first touched. Guard pages sit on both sides.
pub fn mmap_anon(len: usize, write: bool, populate: bool) -> Result<*mut u8, Errno> {
    checked(syscall6(sysabi::SYS_MMAP, 0, len as u64, sysabi::PROT_READ | if write { sysabi::PROT_WRITE } else { 0 }, if populate { sysabi::MAP_POPULATE } else { 0 }, 0, 0)).map(|a| a as *mut u8)
}
/// Maps `count` huge (2 MiB) pages of zeroed memory, 2 MiB aligned, allocated at once.
pub fn mmap_huge(count: usize, write: bool) -> Result<*mut u8, Errno> {
    checked(syscall6(sysabi::SYS_MMAP, 0, count as u64 * 2 * 1024 * 1024, sysabi::PROT_READ | if write { sysabi::PROT_WRITE } else { 0 }, sysabi::MAP_HUGE, 0, 0)).map(|a| a as *mut u8)
}
/// Moves idle pages of `[addr, addr + len)` into the compressed in-memory swap; returns how many moved.
pub fn pageout(addr: *mut u8, len: usize) -> Result<u64, Errno> { checked(syscall4(sysabi::SYS_PAGEOUT, addr as u64, len as u64, 0, 0)) }
/// Like [`pageout`], but pages that do not compress are moved too (they go to disk when the system writes swap out).
pub fn pageout_force(addr: *mut u8, len: usize) -> Result<u64, Errno> { checked(syscall4(sysabi::SYS_PAGEOUT, addr as u64, len as u64, sysabi::PAGEOUT_FORCE, 0)) }
/// Maps the first `pages` pages of shared object `id`; `private` makes writes copy-on-write.
pub fn mmap_shm(id: u32, pages: usize, write: bool, private: bool) -> Result<*mut u8, Errno> {
    checked(syscall6(sysabi::SYS_MMAP, 0, pages as u64 * 4096, sysabi::PROT_READ | if write { sysabi::PROT_WRITE } else { 0 },
        sysabi::MAP_SHM | if private { sysabi::MAP_PRIVATE } else { 0 }, id as u64, 0)).map(|a| a as *mut u8)
}
/// Maps a private copy of up to `len` bytes of the file at the absolute `path`, read now with the caller's rights.
pub fn mmap_file(path: &str, len: usize, write: bool) -> Result<*mut u8, Errno> {
    checked(syscall6(sysabi::SYS_MMAP, 0, len as u64, sysabi::PROT_READ | if write { sysabi::PROT_WRITE } else { 0 }, sysabi::MAP_FILE, path.as_ptr() as u64, path.len() as u64)).map(|a| a as *mut u8)
}
/// Maps a file writable, for `msync` to write back (ABI 1.5 `MAP_WRITEBACK`).
pub fn mmap_file_writeback(path: &str, len: usize) -> Result<*mut u8, Errno> {
    checked(syscall6(sysabi::SYS_MMAP, 0, len as u64, sysabi::PROT_READ | sysabi::PROT_WRITE, sysabi::MAP_FILE | sysabi::MAP_WRITEBACK, path.as_ptr() as u64, path.len() as u64)).map(|a| a as *mut u8)
}
/// Maps a file's page-cache entry (ABI 1.5 `MAP_SHARED`): every process mapping the path sees writes at once, and
/// `read`/`put` go through it. With `writeback`, `msync` writes the pages to the file now; otherwise the last
/// writable mapping writes them back when it goes.
pub fn mmap_file_shared(path: &str, len: usize, write: bool, writeback: bool) -> Result<*mut u8, Errno> {
    let flags = sysabi::MAP_FILE | sysabi::MAP_SHARED | if writeback { sysabi::MAP_WRITEBACK } else { 0 };
    checked(syscall6(sysabi::SYS_MMAP, 0, len as u64, sysabi::PROT_READ | if write { sysabi::PROT_WRITE } else { 0 }, flags, path.as_ptr() as u64, path.len() as u64)).map(|a| a as *mut u8)
}
/// Writes a `MAP_WRITEBACK` mapping back to its file; returns the bytes written.
pub fn msync(addr: *mut u8) -> Result<u64, Errno> { checked(syscall(sysabi::SYS_MSYNC, addr as u64, 0)) }
pub fn munmap(addr: *mut u8, len: usize) -> Result<(), Errno> { checked(syscall(sysabi::SYS_MUNMAP, addr as u64, len as u64)).map(|_| ()) }
pub fn mprotect(addr: *mut u8, len: usize, write: bool) -> Result<(), Errno> {
    checked(syscall4(sysabi::SYS_MPROTECT, addr as u64, len as u64, sysabi::PROT_READ | if write { sysabi::PROT_WRITE } else { 0 }, 0)).map(|_| ())
}
/// Raw `mprotect` with any `PROT_*` combination (ABI 1.5: `PROT_EXEC` makes pages executable and read-only).
pub fn mprotect_prot(addr: *mut u8, len: usize, prot: u64) -> Result<(), Errno> { checked(syscall4(sysabi::SYS_MPROTECT, addr as u64, len as u64, prot, 0)).map(|_| ()) }
/// Maps anonymous memory at exactly `addr` (ABI 1.5 `MAP_FIXED`); `Exist` if anything is mapped there.
pub fn mmap_fixed(addr: u64, len: usize, write: bool) -> Result<*mut u8, Errno> {
    checked(syscall6(sysabi::SYS_MMAP, addr, len as u64, sysabi::PROT_READ | if write { sysabi::PROT_WRITE } else { 0 }, sysabi::MAP_FIXED, 0, 0)).map(|a| a as *mut u8)
}
pub fn shm_open(name: &str, pages: usize, flags: u64) -> Result<u32, Errno> {
    checked(syscall4(sysabi::SYS_SHM_OPEN, name.as_ptr() as u64, name.len() as u64, pages as u64, flags)).map(|i| i as u32)
}
pub fn shm_unlink(name: &str) -> Result<(), Errno> { checked(syscall(sysabi::SYS_SHM_UNLINK, name.as_ptr() as u64, name.len() as u64)).map(|_| ()) }
pub fn mem_stat(which: u64) -> u64 { syscall(sysabi::SYS_MEM_STAT, which, 0) }

/// Releases the newest `pages` anonymous pages.
pub fn mem_shrink(pages: u64) -> Result<(), Errno> { checked(syscall(sysabi::SYS_MEM_SHRINK, pages, 0)).map(|_| ()) }

/// Returns `None` on kernels that do not implement the ABI query.
pub fn console_abi() -> Option<ConsoleAbi> {
    ConsoleAbi::decode(syscall(SYS_CONSOLE_ABI, 0, 0))
}

pub use linked_list_allocator;

#[inline(always)]
pub fn syscall(n: u64, a: u64, b: u64) -> u64 {
    let r: u64;
    unsafe { core::arch::asm!("int 0x80", inlateout("rax") n => r, in("rdi") a, in("rsi") b, options(nostack)) };
    r
}

#[inline(always)]
pub fn syscall4(n: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let r: u64;
    unsafe { core::arch::asm!("int 0x80", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, options(nostack)) };
    r
}

#[inline(always)]
pub fn syscall6(n: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
    let r: u64;
    unsafe { core::arch::asm!("int 0x80", inlateout("rax") n => r, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, in("r8") e, in("r9") f, options(nostack)) };
    r
}

/// Writes all of `b`, waiting while the console buffer is full.
pub fn say_all(mut b: &[u8]) {
    while !b.is_empty() {
        let n = syscall(SYS_SAY, b.as_ptr() as u64, b.len().min(4096) as u64) as usize;
        if n == 0 || n > b.len() { sleep(10); continue; }
        b = &b[n..];
    }
}
/// Blocks until the console delivers a line; returns its length.
/// Reads a console line into `buf`; returns its length (0 if the call failed).
pub fn read_line(buf: &mut [u8]) -> usize {
    let n = syscall(SYS_READ, buf.as_mut_ptr() as u64, buf.len() as u64);
    if sysabi::is_error(n) || n == u64::MAX { 0 } else { (n as usize).min(buf.len()) }
}
/// Hands a request to the system service without waiting (ABI 1.7). The answer arrives as a message on the
/// channel of `h` (read it on the other end): `tag`, the answer's full length, then up to 4088 bytes of it.
pub fn call_async(req: &[u8], h: u32, tag: u32) -> Result<(), Errno> {
    checked(syscall4(sysabi::SYS_CALL_ASYNC, req.as_ptr() as u64, req.len() as u64, h as u64, tag as u64)).map(|_| ())
}
/// Withdraws a `call_async` request (ABI 1.26). Ok: nothing was done for it and no answer comes. `Again`: it is
/// being carried out and its answer comes. `NoEnt`: it was answered already, or never sent.
pub fn call_cancel(h: u32, tag: u32) -> Result<(), Errno> { checked(syscall(sysabi::SYS_CALL_CANCEL, h as u64, tag as u64)).map(|_| ()) }
/// Sends a file-service request (`id`, then each argument after a zero byte) and reads its status line:
/// `ok`, or an error line that starts with the errno number (ABI 1.7 file locks and watches).
pub fn file_request(id: u8, args: &[&[u8]]) -> Result<(), Errno> {
    let mut req = [0u8; 640];
    let mut n = 0;
    req[n] = id; n += 1;
    for a in args {
        if n + 1 + a.len() > req.len() { return Err(Errno::TooBig); }
        req[n] = 0; n += 1;
        req[n..n + a.len()].copy_from_slice(a); n += a.len();
    }
    let mut out = [0u8; 512];
    let got = call(&req[..n], &mut out).min(out.len());
    let body = &out[..got];
    let Some(z) = body.iter().position(|&b| b == 0) else { return Err(Errno::Inval) };
    let line = &body[z + 1..];
    let line = line.strip_prefix(&[3u8][..]).unwrap_or(line);
    if line.starts_with(b"ok") { return Ok(()); }
    let num = line.iter().take_while(|b| b.is_ascii_digit()).fold(0u64, |v, b| v * 10 + (b - b'0') as u64);
    Err(Errno::from_ret(num.wrapping_neg()).unwrap_or(Errno::Inval))
}
fn dec(mut v: u64, buf: &mut [u8; 20]) -> &[u8] {
    let mut i = buf.len();
    loop { i -= 1; buf[i] = b'0' + (v % 10) as u8; v /= 10; if v == 0 { break; } }
    &buf[i..]
}
/// Locks a whole file: mode "sh" (shared), "ex" (exclusive) or "un" (unlock). `timeout_ms` 0 tries once; `None`
/// waits as long as it takes (ABI 1.7).
pub fn flock(path: &str, mode: &str, timeout_ms: Option<u64>) -> Result<(), Errno> {
    let mut b = [0u8; 20];
    let t: &[u8] = match timeout_ms { Some(ms) => dec(ms, &mut b), None => b"-1" };
    file_request(sysabi::CALL_FLOCK, &[path.as_bytes(), mode.as_bytes(), t])
}
/// Watches `path` (a file, a folder's entries, or with `recursive` everything below it); notices arrive
/// through channel end `h` at its other end (ABI 1.7).
pub fn fs_watch(path: &str, h: u32, recursive: bool) -> Result<(), Errno> {
    let mut b = [0u8; 20];
    file_request(sysabi::CALL_WATCH, &[path.as_bytes(), dec(h as u64, &mut b), if recursive { b"r" } else { b"" }])
}
pub fn fs_unwatch(h: u32) -> Result<(), Errno> {
    let mut b = [0u8; 20];
    file_request(sysabi::CALL_UNWATCH, &[dec(h as u64, &mut b)])
}

/// A network connection (ABI 1.16, `CALL_NET_*`). The process that opened it is the only one that can use
/// it; it is closed when the process ends.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NetConn(pub u32);
/// A connection's state, as each [`net_recv`] reports it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NetState { Opening, Open, Eof, Closed, /** A listener nobody has reached yet. */ Listening, /** A listener took a connection: see [`net_accept`]. */ Accepted }
/// The far end of a connection: its address and port. For an IPv6 peer `addr6` holds the address and `addr` is
/// zero.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NetPeer { pub addr: [u8; 4], pub addr6: Option<[u8; 16]>, pub port: u16 }
/// An IPv6 address in words (`::` once at most; no embedded IPv4 form), without allocating.
pub fn parse_ip6(t: &[u8]) -> Option<[u8; 16]> {
    let group = |w: &[u8]| -> Option<u16> {
        (!w.is_empty() && w.len() <= 4).then_some(())?;
        w.iter().try_fold(0u16, |v, &b| Some(v << 4 | (b as char).to_digit(16)? as u16))
    };
    let fill = |part: &[u8], out: &mut [u16; 8]| -> Option<usize> {
        if part.is_empty() { return Some(0); }
        let mut n = 0;
        for w in part.split(|&b| b == b':') { if n == 8 { return None; } out[n] = group(w)?; n += 1; }
        Some(n)
    };
    let (mut head, mut tail) = ([0u16; 8], [0u16; 8]);
    let pos = t.windows(2).position(|w| w == b"::");
    let (h, tl, gap) = match pos {
        Some(i) => { if t[i + 2..].windows(2).any(|w| w == b"::") { return None; } (fill(&t[..i], &mut head)?, fill(&t[i + 2..], &mut tail)?, true) }
        None => (fill(t, &mut head)?, 0, false),
    };
    if (gap && h + tl > 7) || (!gap && h != 8) { return None; }
    let mut g = [0u16; 8];
    g[..h].copy_from_slice(&head[..h]);
    g[8 - tl..].copy_from_slice(&tail[..tl]);
    let mut a = [0u8; 16];
    for (i, v) in g.iter().enumerate() { a[2 * i..2 * i + 2].copy_from_slice(&v.to_be_bytes()); }
    Some(a)
}
/// `a.b.c.d:port` or `[v6]:port`.
fn parse_peer(t: &[u8]) -> Option<NetPeer> {
    let colon = t.iter().rposition(|&b| b == b':')?;
    let num = |w: &[u8]| -> Option<u64> { (!w.is_empty() && w.len() <= 5 && w.iter().all(|b| b.is_ascii_digit())).then(|| w.iter().fold(0u64, |v, b| v * 10 + (b - b'0') as u64)) };
    let port = num(&t[colon + 1..]).filter(|p| *p <= 65535)? as u16;
    if t.first() == Some(&b'[') && t.get(colon.wrapping_sub(1)) == Some(&b']') {
        let a = parse_ip6(&t[1..colon - 1])?;
        return Some(NetPeer { addr: [0; 4], addr6: Some(a), port });
    }
    let mut addr = [0u8; 4];
    let mut parts = t[..colon].split(|&b| b == b'.');
    for o in addr.iter_mut() { *o = num(parts.next()?).filter(|v| *v <= 255)? as u8; }
    if parts.next().is_some() { return None; }
    Some(NetPeer { addr, addr6: None, port })
}
/// Largest piece [`net_send`] moves in one call ([`net_send_placed`] moves more), and [`net_recv`] into a buffer of up to `NET_PIECE` + 512 bytes.
pub const NET_PIECE: usize = 4096;

/// Sends a network request and returns (the answer line's start and end in `out`, the answer's length).
fn net_request(req: &[u8], out: &mut [u8]) -> Result<(usize, usize, usize), Errno> {
    let got = call(req, out).min(out.len());
    let body = &out[..got];
    let z = body.iter().position(|&b| b == 0).ok_or(Errno::Inval)?;
    let mut start = z + 1;
    if body.get(start) == Some(&3) { start += 1; }
    let end = body[start..].iter().position(|&b| b == b'\n').map_or(got, |e| start + e);
    let line = &body[start..end];
    if line.starts_with(b"ok") { return Ok((start, end, got)); }
    let num = line.iter().take_while(|b| b.is_ascii_digit()).fold(0u64, |v, b| v * 10 + (b - b'0') as u64);
    Err(Errno::from_ret(num.wrapping_neg()).unwrap_or(Errno::Inval))
}
fn ok_num(line: &[u8], word: usize) -> Option<u64> {
    let w = line.split(|&b| b == b' ').nth(word)?;
    if w.is_empty() || !w.iter().all(|b| b.is_ascii_digit()) { return None; }
    Some(w.iter().fold(0u64, |v, b| v * 10 + (b - b'0') as u64))
}
/// Opens a connection: `proto` is "tcp" or "udp"; `host` an IPv4 address, an IPv6 address (`fec0::2` or
/// `[fec0::2]`) or a name (its A records first, then its AAAA records). A TCP connection may still
/// be opening when this returns; [`net_recv`] tells when it is open.
pub fn net_open(proto: &str, host: &str, port: u16) -> Result<NetConn, Errno> {
    let mut b = [0u8; 20];
    let p = dec(port as u64, &mut b);
    let mut req = [0u8; 320];
    let parts: [&[u8]; 4] = [b"", proto.as_bytes(), host.as_bytes(), p];
    let mut n = 0;
    req[n] = sysabi::CALL_NET_OPEN; n += 1;
    for (i, a) in parts.iter().enumerate() {
        if n + 1 + a.len() > req.len() { return Err(Errno::TooBig); }
        if i > 0 { req[n] = 0; n += 1; }
        req[n..n + a.len()].copy_from_slice(a); n += a.len();
    }
    let mut out = [0u8; 512];
    let (s, e, _) = net_request(&req[..n], &mut out)?;
    ok_num(&out[s..e], 1).map(|id| NetConn(id as u32)).ok_or(Errno::Inval)
}
/// Sends up to [`NET_PIECE`] bytes; returns how many were taken (0: still opening, or the buffer is full).
pub fn net_send(c: NetConn, data: &[u8]) -> Result<usize, Errno> {
    let n = data.len().min(NET_PIECE);
    let mut req = [0u8; NET_SEND_ROOM + NET_PIECE];
    req[NET_SEND_ROOM..NET_SEND_ROOM + n].copy_from_slice(&data[..n]);
    net_send_placed(c, &mut req[..NET_SEND_ROOM + n], NET_SEND_ROOM)
}
/// What [`net_send_placed`] needs before the data.
pub const NET_SEND_ROOM: usize = 32;
/// Sends the bytes of `buf` from `at` on, up to 16 KB (`NET_CHUNK_MAX`) a call and without copying them first: the
/// fastest way to send much. The [`NET_SEND_ROOM`] bytes before `at` are overwritten, which may be data that was sent
/// before. Returns how many bytes were taken.
pub fn net_send_placed(c: NetConn, buf: &mut [u8], at: usize) -> Result<usize, Errno> {
    if at < NET_SEND_ROOM || at > buf.len() { return Err(Errno::Inval); }
    let end = buf.len().min(at + sysabi::NET_CHUNK_MAX);
    let mut b = [0u8; 20];
    let id = dec(c.0 as u64, &mut b);
    // The call, no folder, the connection's number, and the data after a zero byte.
    let from = at - id.len() - 3;
    buf[from] = sysabi::CALL_NET_SEND;
    buf[from + 1] = 0;
    buf[from + 2..at - 1].copy_from_slice(id);
    buf[at - 1] = 0;
    let mut out = [0u8; 512];
    let (s, e, _) = net_request(&buf[from..end], &mut out)?;
    ok_num(&out[s..e], 1).map(|k| k as usize).ok_or(Errno::Inval)
}
/// Takes what has arrived, up to `buf.len()` bytes; a UDP datagram at a time. A download goes fastest with a buffer of
/// `NET_CHUNK_MAX` + 512 bytes (17 KB): the kernel then answers straight into it, 16 KB at a time. What lies in the
/// buffer after the bytes received is undefined.
pub fn net_recv(c: NetConn, buf: &mut [u8]) -> Result<(usize, NetState), Errno> { net_recv_from(c, buf).map(|(k, st, _)| (k, st)) }
/// Listens on `port` of every address: `proto` is "tcp" (take connections with [`net_accept`]) or "udp"
/// (datagrams from anyone: [`net_recv_from`] names the sender and [`net_send`] answers the last one). Ports
/// below 1024 are the admin's; the firewall lets connections to the port in while it listens.
pub fn net_listen(proto: &str, port: u16) -> Result<NetConn, Errno> { net_open(proto, "*", port) }
/// A connection that reached TCP listener `l`, if one is waiting, with its far end.
pub fn net_accept(l: NetConn) -> Result<Option<(NetConn, NetPeer)>, Errno> {
    let mut buf = [0u8; 64];
    match net_recv_from(l, &mut buf)? {
        (k, NetState::Accepted, _) => {
            let t = &buf[..k];
            let sp = t.iter().position(|&b| b == b' ').ok_or(Errno::Inval)?;
            let id = ok_num(&t[..sp], 0).ok_or(Errno::Inval)?;
            Ok(Some((NetConn(id as u32), parse_peer(&t[sp + 1..]).ok_or(Errno::Inval)?)))
        }
        _ => Ok(None),
    }
}
/// [`net_recv`], and for a UDP listener the sender of the datagram.
pub fn net_recv_from(c: NetConn, buf: &mut [u8]) -> Result<(usize, NetState, Option<NetPeer>), Errno> {
    let mut b1 = [0u8; 20];
    let mut b2 = [0u8; 20];
    let id = dec(c.0 as u64, &mut b1);
    // A large buffer takes the answer itself; what precedes the data in it is moved over afterwards.
    let direct = buf.len() > NET_PIECE + 512;
    let max = dec(if direct { (buf.len() - 512).min(sysabi::NET_CHUNK_MAX) } else { buf.len().min(NET_PIECE) } as u64, &mut b2);
    let mut req = [0u8; 64];
    let mut n = 0;
    req[n] = sysabi::CALL_NET_RECV; n += 1;
    for (i, a) in [&b""[..], id, max].iter().enumerate() {
        if i > 0 { req[n] = 0; n += 1; }
        req[n..n + a.len()].copy_from_slice(a); n += a.len();
    }
    if direct {
        let (s, e, got) = net_request(&req[..n], buf)?;
        let (k, state, from) = recv_line(&buf[s..e])?;
        let at = (e + 1).min(got);
        let k = k.min(got - at);
        buf.copy_within(at..at + k, 0);
        return Ok((k, state, from));
    }
    let mut out = [0u8; NET_PIECE + 512];
    let (s, e, got) = net_request(&req[..n], &mut out)?;
    let (k, state, from) = recv_line(&out[s..e])?;
    let data = &out[(e + 1).min(got)..got];
    let k = k.min(data.len()).min(buf.len());
    buf[..k].copy_from_slice(&data[..k]);
    Ok((k, state, from))
}
/// The answer line of a receive: bytes, state, and for a UDP listener the sender.
fn recv_line(line: &[u8]) -> Result<(usize, NetState, Option<NetPeer>), Errno> {
    let k = ok_num(line, 1).ok_or(Errno::Inval)? as usize;
    let state = match line.split(|&b| b == b' ').nth(2) {
        Some(b"opening") => NetState::Opening, Some(b"open") => NetState::Open, Some(b"eof") => NetState::Eof,
        Some(b"listening") => NetState::Listening, Some(b"accepted") => NetState::Accepted, _ => NetState::Closed,
    };
    Ok((k, state, line.split(|&b| b == b' ').nth(3).and_then(parse_peer)))
}
/// One connection [`net_wait`] found ready.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NetReady { pub conn: NetConn, pub read: bool, pub write: bool, /** Not open (closed or never opened). */ pub gone: bool }
/// Sleeps until one of `conns` (at most 8) is ready for what is asked, `read` (a receive would report data, a
/// datagram, a taken connection, the end or a failure) and/or `write` (a send would take bytes), or `ms` pass
/// (at most `NET_WAIT_MAX_MS`; 0 only looks). Fills `out` with the ready ones and returns how many: 0 when the
/// time passed (ABI 1.24, `CALL_NET_WAIT`).
pub fn net_wait(conns: &[NetConn], read: bool, write: bool, ms: u32, out: &mut [NetReady]) -> Result<usize, Errno> {
    if conns.is_empty() || conns.len() > sysabi::NET_OPEN_MAX || !(read || write) { return Err(Errno::Inval); }
    let mut req = [0u8; 160];
    let mut n = 0;
    req[n] = sysabi::CALL_NET_WAIT; n += 1;
    let mut b = [0u8; 20];
    let want: &[u8] = match (read, write) { (true, true) => b"rw", (true, false) => b"r", _ => b"w" };
    req[n] = 0; n += 1;
    let t = dec(ms as u64, &mut b); req[n..n + t.len()].copy_from_slice(t); n += t.len();
    req[n] = 0; n += 1;
    req[n..n + want.len()].copy_from_slice(want); n += want.len();
    for c in conns {
        let t = dec(c.0 as u64, &mut b);
        req[n] = 0; n += 1;
        req[n..n + t.len()].copy_from_slice(t); n += t.len();
    }
    let mut ans = [0u8; 512];
    let (s, e, _) = net_request(&req[..n], &mut ans)?;
    let mut k = 0;
    for w in ans[s..e].split(|&b| b == b' ').skip(2) {
        let Some(colon) = w.iter().position(|&b| b == b':') else { continue };
        let id = w[..colon].iter().try_fold(0u32, |v, b| b.is_ascii_digit().then(|| v * 10 + (b - b'0') as u32));
        let (Some(id), Some(slot)) = (id, out.get_mut(k)) else { continue };
        let f = &w[colon + 1..];
        *slot = NetReady { conn: NetConn(id), read: f.contains(&b'r'), write: f.contains(&b'w'), gone: f == b"x" };
        k += 1;
    }
    Ok(k)
}
/// The shell call `applog` (`aush::calls::APPLOG`).
pub const CALL_APPLOG: u8 = 0x9B;
/// The longest line `applog` keeps; longer text is cut.
pub const APPLOG_LINE_MAX: usize = 240;
/// Adds a line to the program's own log, `~/Library/Logs/<app>.log` of the person running it: the kernel names
/// the log after the calling app (or program) and adds the time, the uptime and the pid. Needs no permission.
/// Text past `APPLOG_LINE_MAX` bytes is cut; control characters are dropped. Never log secrets.
pub fn applog(text: &str) -> Result<(), Errno> {
    let mut req = [0u8; 8 + APPLOG_LINE_MAX];
    req[0] = CALL_APPLOG;
    req[2..6].copy_from_slice(b"line");
    let mut n = 7;
    for &b in text.as_bytes().iter().take(APPLOG_LINE_MAX) { req[n] = if b == 0 { b' ' } else { b }; n += 1; }
    let mut ans = [0u8; 512];
    net_request(&req[..n], &mut ans).map(|_| ())
}
/// Something to set about a TCP connection ([`net_set`]). Times are in seconds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NetSet { /** Nothing more will be sent; receiving goes on. */ Finish, /** Small sends go out at once. */ NoDelay(bool), /** 0: off. */ KeepAlive(u32), Timeout(u32) }
/// Sets something about a TCP connection (ABI 1.28, `CALL_NET_SET`).
pub fn net_set(c: NetConn, what: NetSet) -> Result<(), Errno> {
    let (name, value): (&[u8], Option<u32>) = match what {
        NetSet::Finish => (b"finish", None), NetSet::NoDelay(on) => (b"nodelay", Some(on as u32)),
        NetSet::KeepAlive(s) => (b"keepalive", Some(s)), NetSet::Timeout(s) => (b"timeout", Some(s)),
    };
    let mut req = [0u8; 64];
    let mut b = [0u8; 20];
    req[0] = sysabi::CALL_NET_SET;
    let mut n = 1;
    let mut add = |t: &[u8]| { n += 1; req[n..n + t.len()].copy_from_slice(t); n += t.len(); };
    add(dec(c.0 as u64, &mut b));
    add(name);
    if let Some(v) = value { add(dec(v as u64, &mut b)); }
    let mut out = [0u8; 512];
    net_request(&req[..n], &mut out).map(|_| ())
}
/// Closes a connection (TCP sends FIN).
pub fn net_close(c: NetConn) -> Result<(), Errno> {
    let mut b = [0u8; 20];
    let id = dec(c.0 as u64, &mut b);
    let mut req = [0u8; 32];
    let n = 2 + id.len();
    req[0] = sysabi::CALL_NET_CLOSE; req[1] = 0;
    req[2..n].copy_from_slice(id);
    let mut out = [0u8; 512];
    net_request(&req[..n], &mut out).map(|_| ())
}

/// App surfaces (ABI 1.15, `CALL_SURFACE`): sends a surface request and reads its status line: `ok`, `ok <n>`
/// (returns n, 0 for a plain `ok`), or an errno.
fn surface_request(req: &[u8]) -> Result<u32, Errno> {
    let mut v = [0u32; 1];
    surface_request_n(req, &mut v).map(|_| v[0])
}
/// A surface request whose answer is `ok` and numbers: fills `nums` with as many as there are.
fn surface_request_n(req: &[u8], nums: &mut [u32]) -> Result<usize, Errno> {
    let mut out = [0u8; 256];
    let got = call_result(req, &mut out)?.min(out.len());
    let body = &out[..got];
    let Some(z) = body.iter().position(|&b| b == 0) else { return Err(Errno::Inval) };
    let line = &body[z + 1..];
    let line = line.strip_prefix(&[3u8][..]).unwrap_or(line);
    if let Some(rest) = line.strip_prefix(b"ok") {
        let mut n = 0;
        for word in rest.split(|b| *b == b' ' || *b == b'\n').filter(|w| !w.is_empty()) {
            if n == nums.len() || !word.iter().all(|b| b.is_ascii_digit()) { break; }
            nums[n] = word.iter().fold(0u32, |v, b| v.wrapping_mul(10).wrapping_add((b - b'0') as u32));
            n += 1;
        }
        return Ok(n);
    }
    let num = line.iter().take_while(|b| b.is_ascii_digit()).fold(0u64, |v, b| v * 10 + (b - b'0') as u64);
    Err(Errno::from_ret(num.wrapping_neg()).unwrap_or(Errno::Inval))
}
/// A surface as the desktop holds it (ABI 1.21, see `sysabi::SURF_DESCRIBE`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SurfaceDesc { pub id: u32, pub generation: u32, pub w: u32, pub h: u32, pub format: u32, pub min_stride: u32, pub submitted: u32, pub presented: u32 }
pub fn surface_describe(id: u32) -> Result<SurfaceDesc, Errno> {
    let mut req = [0u8; 6];
    req[0] = sysabi::CALL_SURFACE; req[1] = sysabi::SURF_DESCRIBE;
    req[2..6].copy_from_slice(&id.to_le_bytes());
    let mut v = [0u32; 8];
    if surface_request_n(&req, &mut v)? != 8 { return Err(Errno::Inval); }
    Ok(SurfaceDesc { id: v[0], generation: v[1], w: v[2], h: v[3], format: v[4], min_stride: v[5], submitted: v[6], presented: v[7] })
}
/// Gives surface `id` a new size; returns its new generation. Submissions for the old one are refused.
pub fn surface_resize(id: u32, w: u32, h: u32) -> Result<u32, Errno> {
    let mut req = [0u8; 10];
    req[0] = sysabi::CALL_SURFACE; req[1] = sysabi::SURF_RESIZE;
    req[2..6].copy_from_slice(&id.to_le_bytes());
    req[6..8].copy_from_slice(&(w.min(u16::MAX as u32) as u16).to_le_bytes());
    req[8..10].copy_from_slice(&(h.min(u16::MAX as u32) as u16).to_le_bytes());
    surface_request(&req)
}
/// What `SURF_SCALE` gave a surface: its generation, how many pixels its buffer has to a point, in percent, and in all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SurfaceScale { pub generation: u32, pub percent: u32, pub w: u32, pub h: u32 }
/// From now on the buffer of surface `id` has so many percent of the pixels it has points across and down, or what suits the screen
/// (0) (ABI 1.45, see `sysabi::SURF_SCALE`): fewer than asked for where the screen has no more. A new generation.
pub fn surface_scale(id: u32, percent: u32) -> Result<SurfaceScale, Errno> {
    let mut req = [0u8; 8];
    req[0] = sysabi::CALL_SURFACE; req[1] = sysabi::SURF_SCALE;
    req[2..6].copy_from_slice(&id.to_le_bytes());
    req[6..8].copy_from_slice(&(percent.min(u16::MAX as u32) as u16).to_le_bytes());
    let mut v = [0u32; 4];
    if surface_request_n(&req, &mut v)? != 4 { return Err(Errno::Inval); }
    Ok(SurfaceScale { generation: v[0], percent: v[1], w: v[2], h: v[3] })
}
/// The person may give the window of surface `id` a size from `min` to `max` (ABI 1.31, see `sysabi::SURF_LIMITS`);
/// (0, 0) for both: no longer.
pub fn surface_limits(id: u32, min: (u32, u32), max: (u32, u32)) -> Result<(), Errno> {
    let mut req = [0u8; 14];
    req[0] = sysabi::CALL_SURFACE; req[1] = sysabi::SURF_LIMITS;
    req[2..6].copy_from_slice(&id.to_le_bytes());
    for (i, v) in [min.0, min.1, max.0, max.1].iter().enumerate() { req[6 + i * 2..8 + i * 2].copy_from_slice(&(*v.min(&(u16::MAX as u32)) as u16).to_le_bytes()); }
    surface_request(&req).map(|_| ())
}
/// Another title for the window of surface `id` (ABI 1.31; at most `SURF_TITLE_MAX` bytes, cut there).
pub fn surface_retitle(id: u32, title: &str) -> Result<(), Errno> {
    let mut req = [0u8; 6 + sysabi::SURF_TITLE_MAX];
    let mut n = title.len().min(sysabi::SURF_TITLE_MAX);
    while !title.is_char_boundary(n) { n -= 1; }
    req[0] = sysabi::CALL_SURFACE; req[1] = sysabi::SURF_RETITLE;
    req[2..6].copy_from_slice(&id.to_le_bytes());
    req[6..6 + n].copy_from_slice(&title.as_bytes()[..n]);
    surface_request(&req[..6 + n]).map(|_| ())
}
/// Submits the buffer at `addr` (`stride` bytes a row, XRGB8888) for `generation` of surface `id`, with the
/// parts that changed (empty: all). Acquire, submit, release: the buffer is the caller's again when this returns.
/// Returns the submission's sequence number; `Err(Again)` if the surface has another generation now.
pub fn surface_submit_raw(id: u32, generation: u32, addr: u64, stride: u32, changed: &[(u16, u16, u16, u16)]) -> Result<u32, Errno> {
    let mut req = [0u8; 24 + 8 * sysabi::SURF_RECTS_MAX];
    if changed.len() > sysabi::SURF_RECTS_MAX { return Err(Errno::Inval); }
    req[0] = sysabi::CALL_SURFACE; req[1] = sysabi::SURF_SUBMIT;
    req[2..6].copy_from_slice(&id.to_le_bytes());
    req[6..10].copy_from_slice(&generation.to_le_bytes());
    req[10..18].copy_from_slice(&addr.to_le_bytes());
    req[18..22].copy_from_slice(&stride.to_le_bytes());
    req[22] = sysabi::SURF_FMT_XRGB8888;
    req[23] = changed.len() as u8;
    for (i, r) in changed.iter().enumerate() {
        let o = 24 + i * 8;
        for (j, v) in [r.0, r.1, r.2, r.3].iter().enumerate() { req[o + j * 2..o + j * 2 + 2].copy_from_slice(&v.to_le_bytes()); }
    }
    surface_request(&req[..24 + 8 * changed.len()])
}
/// [`surface_submit_raw`] for a slice of pixels with `stride` pixels a row.
pub fn surface_submit(id: u32, generation: u32, pixels: &[u32], stride_px: u32, changed: &[(u16, u16, u16, u16)]) -> Result<u32, Errno> {
    surface_submit_raw(id, generation, pixels.as_ptr() as u64, stride_px.saturating_mul(4), changed)
}
/// A window of `w` x `h` pixels titled `title`; returns its surface id.
pub fn surface_create(w: u32, h: u32, title: &str) -> Result<u32, Errno> {
    let mut req = [0u8; 6 + sysabi::SURF_TITLE_MAX + 16];
    let t = title.as_bytes();
    if t.len() > req.len() - 6 { return Err(Errno::Inval); }
    req[0] = sysabi::CALL_SURFACE; req[1] = sysabi::SURF_CREATE;
    req[2..4].copy_from_slice(&(w.min(u16::MAX as u32) as u16).to_le_bytes());
    req[4..6].copy_from_slice(&(h.min(u16::MAX as u32) as u16).to_le_bytes());
    req[6..6 + t.len()].copy_from_slice(t);
    surface_request(&req[..6 + t.len()])
}
/// Shows `pixels` (`w` x `h`, 0x00RRGGBB, row by row) in surface `id`; `changed` lists the parts that differ
/// from the last commit as (x0, y0, x1, y1), empty for all of it. When this returns, the desktop has the pixels
/// and the buffer may be drawn into again.
pub fn surface_commit(id: u32, pixels: &[u32], changed: &[(u16, u16, u16, u16)]) -> Result<(), Errno> {
    surface_commit_raw(id, pixels.as_ptr() as u64, changed)
}
/// As [`surface_commit`] with the buffer's address as a number (for tests of the kernel's checks).
pub fn surface_commit_raw(id: u32, addr: u64, changed: &[(u16, u16, u16, u16)]) -> Result<(), Errno> {
    let mut req = [0u8; 15 + 8 * sysabi::SURF_RECTS_MAX];
    if changed.len() > sysabi::SURF_RECTS_MAX { return Err(Errno::Inval); }
    req[0] = sysabi::CALL_SURFACE; req[1] = sysabi::SURF_COMMIT;
    req[2..6].copy_from_slice(&id.to_le_bytes());
    req[6..14].copy_from_slice(&addr.to_le_bytes());
    req[14] = changed.len() as u8;
    for (i, r) in changed.iter().enumerate() {
        let o = 15 + i * 8;
        for (j, v) in [r.0, r.1, r.2, r.3].iter().enumerate() { req[o + j * 2..o + j * 2 + 2].copy_from_slice(&v.to_le_bytes()); }
    }
    surface_request(&req[..15 + 8 * changed.len()]).map(|_| ())
}
pub fn surface_destroy(id: u32) -> Result<(), Errno> {
    let mut req = [0u8; 6];
    req[0] = sysabi::CALL_SURFACE; req[1] = sysabi::SURF_DESTROY;
    req[2..6].copy_from_slice(&id.to_le_bytes());
    surface_request(&req).map(|_| ())
}
/// Reads a surface input message (from pid 0): (surface id, kind, a, b), see `sysabi::SURF_EV_*`.
pub fn surface_event(msg: &[u8]) -> Option<(u32, u8, i32, i32)> {
    if msg.len() < sysabi::SURF_MSG_LEN || msg[0] != sysabi::SURF_MSG { return None; }
    let i = |o: usize| i32::from_le_bytes([msg[o], msg[o + 1], msg[o + 2], msg[o + 3]]);
    Some((u32::from_le_bytes([msg[1], msg[2], msg[3], msg[4]]), msg[5], i(6), i(10)))
}

/// Sends one request to the kernel system service and waits for the answer.
/// Sends a request to the kernel's call service; returns the reply's length (0 if the call failed).
pub fn call(req: &[u8], reply: &mut [u8]) -> usize { call_result(req, reply).unwrap_or(0) }
/// As `call`, with the error.
pub fn call_result(req: &[u8], reply: &mut [u8]) -> Result<usize, Errno> {
    let n = syscall4(SYS_CALL, req.as_ptr() as u64, req.len() as u64, reply.as_mut_ptr() as u64, reply.len() as u64);
    if n == u64::MAX { return Err(Errno::Inval); }
    checked(n).map(|n| (n as usize).min(reply.len()))
}
pub fn cpu() -> u64 { syscall(SYS_CPU, 0, 0) }

/// Rings the kernel's doorbell, for a server the kernel started and is waiting on (an answer is ready).
/// Anyone else gets Perm.
pub fn ring_kernel() { let _ = msg_send(0, &[1]); }
pub fn say(s: &str) { syscall(SYS_SAY, s.as_ptr() as u64, s.len() as u64); }
/// Milliseconds since boot, read from the clock page without a system call when there is one (ABI 1.7).
pub fn uptime_ms() -> u64 { clock_page().map_or_else(|| syscall(SYS_UP, 0, 0), |c| c.0) }
/// Milliseconds since boot from the `up` system call, for comparison with [`uptime_ms`].
pub fn uptime_ms_syscall() -> u64 { syscall(SYS_UP, 0, 0) }
/// The clock page's address (ABI 1.7 `getid` selector 10), cached; 1 means there is none.
static TIME_PAGE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Reads the clock page: (monotonic ms, Unix seconds). None if the kernel maps none or it does not check out.
pub fn clock_page() -> Option<(u64, u64)> { clock_page_all().map(|c| (c.0, c.1)) }
/// Minutes the machine's time zone is ahead of UTC (ABI 1.32). None while the system does not know it yet, and on an
/// older one.
pub fn zone_minutes() -> Option<i64> { clock_page_all().map(|c| c.2).filter(|z| (-24 * 60..=24 * 60).contains(z)) }
fn clock_page_all() -> Option<(u64, u64, i64)> {
    use core::sync::atomic::{AtomicU64, Ordering::{Acquire, Relaxed}};
    use sysabi::timepage::*;
    let mut a = TIME_PAGE.load(Relaxed);
    if a == 0 {
        let v = syscall(sysabi::SYS_GETID, sysabi::ID_TIME_PAGE, 0);
        a = if v == 0 || sysabi::is_error(v) { 1 } else { v };
        TIME_PAGE.store(a, Relaxed);
    }
    if a == 1 { return None; }
    let rd = |o: usize| unsafe { core::ptr::read_volatile((a as usize + o) as *const u64) };
    let rd32 = |o: usize| unsafe { core::ptr::read_volatile((a as usize + o) as *const u32) };
    if rd32(OFF_MAGIC) != MAGIC { return None; }
    let zoned = rd32(OFF_VERSION) >= 2;
    let seq = unsafe { &*((a as usize + OFF_SEQ) as *const AtomicU64) };
    for _ in 0..1000 {
        let s0 = seq.load(Acquire);
        if s0 & 1 != 0 { core::hint::spin_loop(); continue; }
        let now = (rd(OFF_MS), rd(OFF_UNIX), if zoned { rd(OFF_ZONE) as i64 } else { ZONE_UNKNOWN });
        core::sync::atomic::fence(Acquire);
        if seq.load(Relaxed) == s0 { return Some(now); }
    }
    None
}
/// True if this kernel has call `nr` (ABI 1.7 `abi_query`); on older kernels, compares with the ABI version.
pub fn has_call(nr: u64) -> bool {
    let r = syscall(sysabi::SYS_ABI_QUERY, nr, 0);
    if !sysabi::is_error(r) && r != u64::MAX { return true; }
    // A kernel before 1.7 has no abi_query: only its own version can answer.
    console_abi().is_some_and(|v| v.minor < 7 && sysabi::since(nr).is_some_and(|s| s <= v.minor))
}
/// The minor ABI version that added call `nr`, as this kernel reports it.
pub fn abi_query(nr: u64) -> Result<(u32, u32), Errno> { checked(syscall(sysabi::SYS_ABI_QUERY, nr, 0)).map(|v| (v as u32, (v >> 32) as u32)) }
pub fn pid() -> u64 { syscall(SYS_PID, 0, 0) }
pub fn yield_now() { syscall(SYS_YIELD, 0, 0); }
pub fn sleep(ms: u64) { syscall(SYS_SLEEP, ms, 0); }
/// Ends this program. The call does not return; the loop asks again rather than spin if it ever did.
pub fn exit(code: i32) -> ! { loop { syscall(SYS_END, code as u64, 0); } }

/// Small fixed-buffer formatter so programs can print numbers without a heap.
pub struct Line { buf: [u8; 256], n: usize }
impl Line {
    pub const fn new() -> Line { Line { buf: [0; 256], n: 0 } }
    pub fn s(&mut self, t: &str) -> &mut Self { for &b in t.as_bytes() { if self.n < 255 { self.buf[self.n] = b; self.n += 1; } } self }
    /// The text so far.
    pub fn bytes(&self) -> &[u8] { &self.buf[..self.n] }
    pub fn h(&mut self, v: u64) -> &mut Self {
        self.s("0x");
        let mut started = false;
        for i in (0..16).rev() { let d = ((v >> (i * 4)) & 15) as u8; if d != 0 || started || i == 0 { started = true; if self.n < 255 { self.buf[self.n] = b"0123456789abcdef"[d as usize]; self.n += 1; } } }
        self
    }
    pub fn u(&mut self, mut v: u64) -> &mut Self {
        let mut d = [0u8; 20]; let mut i = 0;
        loop { d[i] = b'0' + (v % 10) as u8; v /= 10; i += 1; if v == 0 { break; } }
        while i > 0 { i -= 1; if self.n < 255 { self.buf[self.n] = d[i]; self.n += 1; } }
        self
    }
    pub fn i(&mut self, v: i64) -> &mut Self { if v < 0 { self.s("-"); } self.u(v.unsigned_abs()) }
    pub fn hex(&mut self, v: u64) -> &mut Self {
        self.s("0x");
        let mut started = false;
        for i in (0..16).rev() {
            let nib = ((v >> (i * 4)) & 0xF) as u8;
            if nib != 0 || started || i == 0 { started = true; let c = if nib < 10 { b'0' + nib } else { b'a' + nib - 10 }; if self.n < 255 { self.buf[self.n] = c; self.n += 1; } }
        }
        self
    }
    /// Prints the line. A full one is cut, never joined to the next.
    pub fn say(&mut self) { self.n = self.n.min(254); self.s("\n"); syscall(SYS_SAY, self.buf.as_ptr() as u64, self.n as u64); self.n = 0; }
}

/// The panic handler of every program: one line with the source location (no allocation), then exit 101.
pub fn panic_report(i: &core::panic::PanicInfo) -> ! {
    let mut l = Line::new();
    l.s("panic in user program");
    if let Some(at) = i.location() { l.s(" at ").s(at.file()).s(":").u(at.line() as u64); }
    l.say();
    exit(101)
}

#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[no_mangle]
        pub extern "C" fn _start() -> ! { $crate::harden(); let code: i32 = $main(); $crate::exit(code) }
        #[panic_handler]
        fn panic(i: &core::panic::PanicInfo) -> ! { $crate::panic_report(i) }
    };
}

/// Moves the program onto a bigger stack of `size` bytes (mapped, with a guard page each side) and runs `f` there.
/// For programs whose work needs more than the 64 KiB the kernel gives every process. Falls back to calling `f`
/// on the current stack if the mapping fails.
pub fn run_on_stack(size: usize, f: extern "C" fn() -> !) -> ! {
    let size = size.next_multiple_of(4096);
    match mmap_anon(size, true, false) {
        Ok(base) => {
            let top = (base as u64 + size as u64) & !15;
            // `call` pushes the return address, leaving the stack as the ABI expects at a function's entry.
            unsafe { core::arch::asm!("mov rsp, {top}", "xor ebp, ebp", "call {f}", "ud2", top = in(reg) top, f = in(reg) f, options(noreturn)) }
        }
        Err(_) => f(),
    }
}

/// The stack canary: functions with buffers on the stack (`-Zstack-protector=strong`) store it below their
/// return address and check it before returning. `harden` replaces the build-time value with a random one
/// before `main` runs; only `_start`, which never returns, is on the stack at that point.
#[no_mangle]
pub static mut __stack_chk_guard: u64 = 0x2f8a_61c4_d39e_b705;

/// Called by a function whose canary was overwritten: the stack was smashed, so nothing on it is trusted.
#[no_mangle]
pub extern "C" fn __stack_chk_fail() -> ! {
    syscall(sysabi::SYS_SAY, b"stack smashing detected: the program was stopped\n".as_ptr() as u64, 50);
    loop { syscall(sysabi::SYS_END, sysabi::EXIT_STACK_SMASH as u64, 0); }
}

/// Calls generated code (a JIT's output) at `code`, which takes nothing and returns an `i32` in `eax`.
/// Programs are built with KCFI, which checks a type id stored just before every function it calls
/// indirectly; generated code has none, so it is called here without that check.
pub unsafe fn call_generated(code: *const u8) -> i32 {
    let r: u64;
    core::arch::asm!("call {f}", f = in(reg) code, out("rax") r, clobber_abi("C"));
    r as i32
}

/// Run first by `entry!`: a random stack canary for this process.
#[inline(never)]
pub fn harden() {
    // Written straight into the static (no stack buffer, so this function has no canary of its own).
    let g = unsafe { core::ptr::addr_of_mut!(__stack_chk_guard) };
    syscall(sysabi::SYS_GETRANDOM, g as u64, 8);
}

/// Gives a program a heap of `$size` bytes (in its own .bss) for `alloc`.
#[macro_export]
macro_rules! heap {
    ($size:expr) => {
        static mut HEAP_SPACE: [u8; $size] = [0; $size];
        #[global_allocator]
        static ALLOC: $crate::UserHeap = $crate::UserHeap::empty();
        pub fn heap_init() { unsafe { ALLOC.init(core::ptr::addr_of_mut!(HEAP_SPACE) as *mut u8, $size); } }
    };
}

/// Allocator for single-threaded user processes (no lock needed).
pub struct UserHeap(core::cell::UnsafeCell<linked_list_allocator::Heap>);
unsafe impl Sync for UserHeap {}
impl UserHeap {
    pub const fn empty() -> Self { Self(core::cell::UnsafeCell::new(linked_list_allocator::Heap::empty())) }
    pub unsafe fn init(&self, p: *mut u8, n: usize) { (*self.0.get()).init(p, n) }
}
unsafe impl core::alloc::GlobalAlloc for UserHeap {
    unsafe fn alloc(&self, l: core::alloc::Layout) -> *mut u8 {
        (*self.0.get()).allocate_first_fit(l).map(|p| p.as_ptr()).unwrap_or(core::ptr::null_mut())
    }
    unsafe fn dealloc(&self, p: *mut u8, l: core::alloc::Layout) {
        if let Some(p) = core::ptr::NonNull::new(p) { (*self.0.get()).deallocate(p, l) }
    }
}

/// Allocator for single-threaded programs that grows on demand: it starts with no memory and maps another
/// region (`step` bytes, or half of what the regions for small blocks have once that is more) whenever the ones it has are full, up to `limit` bytes in
/// all or what the kernel lets the program map (`STAT_MAP_LIMIT`). Pages are touched only when used, and a service promises
/// (commits) little more than it has grown to, so many small services can run without each reserving room for its largest request.
///
/// A block larger than such a region has one to itself, in which nothing small is put, so that the region is empty again
/// when the block is freed. Before the heap grows, the empty regions are given back: a program that needs large blocks of
/// ever new sizes one after the other (pictures, windows) would otherwise fill its room with holes that fit nothing.
/// Once half of the places for regions are taken, a region is at least half as large as all there are, and holds several large
/// blocks: so the places do not run out before the memory does.
pub struct GrowHeap { regions: core::cell::UnsafeCell<[HeapRegion; HEAP_REGIONS]>, used: core::cell::Cell<usize>, step: usize, limit: usize }
const HEAP_REGIONS: usize = 96;
/// `len` 0: none. `own`: it is there for one block.
struct HeapRegion { base: usize, len: usize, own: bool, heap: linked_list_allocator::Heap }
impl HeapRegion { const NONE: HeapRegion = HeapRegion { base: 0, len: 0, own: false, heap: linked_list_allocator::Heap::empty() }; }
unsafe impl Sync for GrowHeap {}
impl GrowHeap {
    pub const fn new(step: usize, limit: usize) -> Self {
        Self { regions: core::cell::UnsafeCell::new([const { HeapRegion::NONE }; HEAP_REGIONS]), used: core::cell::Cell::new(0), step, limit }
    }
    /// Bytes mapped for the heap so far.
    pub fn mapped(&self) -> usize { self.used.get() }
}
unsafe impl core::alloc::GlobalAlloc for GrowHeap {
    unsafe fn alloc(&self, l: core::alloc::Layout) -> *mut u8 {
        let regions = &mut *self.regions.get();
        for r in regions.iter_mut().filter(|r| r.len != 0 && !r.own) {
            if let Ok(p) = r.heap.allocate_first_fit(l) { return p.as_ptr(); }
        }
        for r in regions.iter_mut().filter(|r| r.len != 0 && r.heap.used() == 0) {
            if munmap(r.base as *mut u8, r.len).is_err() { continue; }
            self.used.set(self.used.get() - r.len);
            *r = HeapRegion::NONE;
        }
        // A new region, big enough for this block and the heap's bookkeeping.
        let need = match l.size().checked_add(l.align() + 2 * 4096) { Some(n) => n & !4095, None => return core::ptr::null_mut() };
        let common: usize = regions.iter().filter(|r| !r.own).map(|r| r.len).sum();
        let many = regions.iter().filter(|r| r.len != 0).count() >= HEAP_REGIONS / 2;
        let step = self.step.max(if many { self.used.get() } else { common } / 2).next_multiple_of(4096);
        let own = need > step;
        let Some(slot) = regions.iter_mut().find(|r| r.len == 0) else { return core::ptr::null_mut() };
        // If there is no room for a whole step, a region for this block alone may still fit.
        for want in [need.max(step), need] {
            if self.used.get().saturating_add(want) > self.limit { continue; }
            let Ok(base) = mmap_anon(want, true, false) else { continue };
            self.used.set(self.used.get() + want);
            *slot = HeapRegion { base: base as usize, len: want, own, heap: linked_list_allocator::Heap::empty() };
            slot.heap.init(base, want);
            return slot.heap.allocate_first_fit(l).map(|p| p.as_ptr()).unwrap_or(core::ptr::null_mut());
        }
        core::ptr::null_mut()
    }
    unsafe fn dealloc(&self, p: *mut u8, l: core::alloc::Layout) {
        let a = p as usize;
        let regions = &mut *self.regions.get();
        if let (Some(r), Some(p)) = (regions.iter_mut().find(|r| r.len != 0 && a >= r.base && a < r.base + r.len), core::ptr::NonNull::new(p)) { r.heap.deallocate(p, l) }
    }
}

/// Calls for user-mode drivers. The kernel answers them only for a process
/// it started as the driver of one PCI device; anyone else gets nothing.
pub mod drv {
    use super::{syscall, syscall4};
    pub const SYS_DEV: u64 = 0x80;
    pub const SYS_CFG: u64 = 0x81;
    pub const SYS_MAP: u64 = 0x82;
    pub const SYS_DMA: u64 = 0x83;
    pub const SYS_PHYS: u64 = 0x84;
    pub const SYS_SCREEN: u64 = 0x85;
    const SYS_PROBE_READ: u64 = 0x86;
    const SYS_VCS_PROBE: u64 = 0x87;
    const SYS_NIC: u64 = 0x88;
    const SYS_BLK: u64 = 0x89;
    const SYS_SND: u64 = 0x8a;
    const SYS_USB: u64 = 0x8b;

    /// Storage drivers: hands the kernel the DMA mailbox (`sysabi::blk` layout) it posts disk requests through.
    pub fn blk_register(va: u64) -> bool { syscall(SYS_BLK, 0, va) == 0 }
    /// Sound drivers: hands the kernel the DMA mailbox (`sysabi::snd` layout) holding the PCM ring.
    pub fn snd_register(va: u64) -> bool { syscall(SYS_SND, 0, va) == 0 }
    /// USB host controller drivers: hands the kernel the input and device-list mailbox (`sysabi::usb` layout).
    pub fn usb_register(va: u64) -> bool { syscall(SYS_USB, 0, va) == 0 }
    /// Legacy character devices (printer port, serial port): hands the kernel the `sysabi::chr` mailbox.
    pub fn chr_register(va: u64) -> bool { syscall(SYS_USB, super::sysabi::chr::REGISTER, va) == 0 }
    /// Platform-management drivers (IPMI): hands the kernel the `sysabi::sensor` mailbox (ABI 1.25).
    pub fn sensor_register(va: u64) -> bool { syscall(SYS_USB, super::sysabi::sensor::REGISTER, va) == 0 }
    /// Network drivers: hands the kernel the DMA mailbox (`sysabi::nic` layout) it exchanges frames through.
    pub fn nic_register(va: u64) -> bool { syscall(SYS_NIC, 0, va) == 0 }

    /// The power contract (ABI 1.20, see `sysabi::SYS_DRV_PM`): from now on the kernel asks this driver to
    /// suspend and resume, and waits for the answers.
    pub fn pm_take() -> bool { syscall4(super::sysabi::SYS_DRV_PM, super::sysabi::DRV_PM_TAKE, 0, 0, 0) == 0 }
    /// The suspend or resume request waiting for this driver, if any: (`DRV_PM_SUSPEND` or `DRV_PM_RESUME`,
    /// seq). Never waits.
    pub fn pm_poll() -> Option<(u64, u32)> {
        let r = syscall4(super::sysabi::SYS_DRV_PM, super::sysabi::DRV_PM_POLL, 0, 0, 0);
        if r == 0 || super::sysabi::is_error(r) { None } else { Some((r >> 32, r as u32)) }
    }
    /// Answers request `seq`: `ok` false when the device did not make it.
    pub fn pm_answer(seq: u32, ok: bool) -> bool { syscall4(super::sysabi::SYS_DRV_PM, super::sysabi::DRV_PM_ANSWER, seq as u64, ok as u64, 0) == 0 }
    /// Waits, without touching the device, until the kernel asks for the resume; returns its seq.
    pub fn pm_wait_resume() -> u32 {
        loop {
            if let Some((super::sysabi::DRV_PM_RESUME, seq)) = pm_poll() { return seq; }
            super::sleep(20);
        }
    }

    /// One check per pass of a driver's main loop. `None`: carry on. `Some(seq)`: set the device up again
    /// from scratch now (it may have lost power) and answer with `pm_answer(seq, ok)`. On a suspend request
    /// this calls `stop` (stop taking work), answers it, and waits without touching the device for the resume.
    pub fn pm_check(stop: impl FnOnce()) -> Option<u32> {
        let (op, seq) = pm_poll()?;
        if op != super::sysabi::DRV_PM_SUSPEND { return Some(seq); }
        stop();
        pm_answer(seq, true);
        Some(pm_wait_resume())
    }

    /// Native probe only: read one kernel-allowlisted display register.
    pub fn probe_read32(offset: u64) -> Option<u32> {
        u32::try_from(syscall(SYS_PROBE_READ, offset, 0)).ok()
    }

    /// Signed Haswell live probe only; no arguments or DMA addresses.
    pub fn vcs_probe() -> u64 { syscall4(SYS_VCS_PROBE, 0, 0, 0, 0) }

    #[derive(Clone, Copy, Default)]
    pub struct Bar { pub base: u64, pub len: u64, pub mem: bool }
    #[derive(Clone, Copy, Default)]
    pub struct Dev { pub vendor: u16, pub device: u16, pub bus: u8, pub dev: u8, pub func: u8, pub irq: u8, pub bars: [Bar; 6],
        /// How the kernel wired the device's interrupt (`IRQ_*`): an interrupt wakes the driver from `sleep`.
        pub irq_mode: u8,
        /// The IOMMU confines the device's DMA to this driver's own buffers (false on older kernels).
        pub dma_confined: bool }
    pub const IRQ_NONE: u8 = 0;
    pub const IRQ_MSI: u8 = 1;
    pub const IRQ_MSIX: u8 = 2;
    pub const IRQ_INTX: u8 = 3;
    impl Dev {
        /// Whether device interrupts wake this driver (it can then sleep long when idle).
        pub fn interrupts(&self) -> bool { self.irq_mode != IRQ_NONE }
    }

    /// How long an idle driver sleeps. A driver whose device interrupt is wired keeps short sleeps until it
    /// has seen the interrupt work: a sleep that ended before its last tick (a wake-up) followed by work from
    /// the device. From then on it sleeps `long`, and the interrupt (or a request from the kernel) wakes it.
    /// If the interrupt never arrives, the driver keeps polling: every `short` ms while the device has news, and after
    /// [`Rest::QUIET_MS`] without any every [`Rest::LOOK_MS`]. (A USB controller with nothing plugged in never has any, and a
    /// keyboard nobody touches; such drivers used to look a hundred times a second for good.) If the interrupt does not
    /// work, the first key after a pause is seen that much later, and no other.
    pub struct Rest { irq: bool, proven: bool, early: bool, short: u64, long: u64, news: u64 }
    impl Rest {
        pub fn new(dev: &Dev, short: u64, long: u64) -> Rest { Rest::with(dev.interrupts(), short, long) }
        /// The same for a device that is no PCI function: `irq` says whether it has an interrupt.
        pub fn with(irq: bool, short: u64, long: u64) -> Rest { Rest { irq, proven: false, early: false, short, long, news: super::uptime_ms() } }
        /// How long after the last news a driver takes its device to be at rest, and how long it sleeps then.
        const QUIET_MS: u64 = 2000;
        const LOOK_MS: u64 = 100;
        /// Whether the interrupt has been seen to work.
        pub fn proven(&self) -> bool { self.proven }
        /// The controller was set up again (after wake from sleep): prove the interrupt again.
        pub fn reset(&mut self) { self.proven = false; self.early = false; self.news = super::uptime_ms(); }
        /// The end of a network driver's pass. `work`: it moved frames; `news`: some came from the adapter, and the
        /// kernel is told, which would otherwise find them at its next tick. Without work the driver sleeps until a
        /// frame, a link change or the kernel wakes it. While its interrupt has not proven itself it looks again a
        /// few hundred times first; doing that always kept a program on the same CPU, which ranks below drivers,
        /// from running for 40 ms after every frame.
        pub fn after(&mut self, work: bool, idle: &mut u32, news: &mut bool) {
            if work {
                *idle = 0;
                if *news { super::ring_kernel(); }
            } else if !self.proven && *idle < 500 { *idle += 1; super::yield_now(); }
            else { self.pass(core::mem::take(news), false); }
        }
        /// One pass of the main loop is over. `device`: the device itself had news this pass (input, frames,
        /// port changes), not the kernel. `busy`: there may be more work at once, so do not sleep.
        pub fn pass(&mut self, device: bool, busy: bool) { self.pass_within(device, busy, u64::MAX) }
        /// The same, when something other than the device and the kernel may have news, which wakes nobody: a sleep of `most`
        /// ms at most.
        pub fn pass_within(&mut self, device: bool, busy: bool, most: u64) {
            if device && self.early && self.irq { self.proven = true; }
            self.early = false;
            let t0 = super::uptime_ms();
            if device || busy { self.news = t0; }
            if busy { return; }
            let quiet = self.irq && t0.saturating_sub(self.news) >= Self::QUIET_MS;
            let want = if self.proven { self.long } else if quiet { Self::LOOK_MS.clamp(self.short, self.long) } else { self.short }.min(most);
            super::sleep(want);
            // `sleep` ends at a tick boundary `ceil(want / 10)` ticks on; anything sooner was a wake-up.
            self.early = super::uptime_ms().saturating_sub(t0) < want.div_ceil(10) * 10;
        }
    }

    fn u64_at(b: &[u8], o: usize) -> u64 { let mut a = [0u8; 8]; a.copy_from_slice(&b[o..o + 8]); u64::from_le_bytes(a) }

    /// The device this driver was started for.
    pub fn dev() -> Option<Dev> {
        let mut b = [0u8; 8 + 6 * 16 + 8];
        let n = syscall4(SYS_DEV, b.as_mut_ptr() as u64, b.len() as u64, 0, 0);
        // A kernel without the interrupt bytes answers 104.
        if n != b.len() as u64 && n != (8 + 6 * 16) as u64 { return None; }
        let irq_mode = if n == b.len() as u64 { b[8 + 6 * 16] } else { IRQ_NONE };
        let dma_confined = n == b.len() as u64 && b[8 + 6 * 16 + 2] & 1 != 0;
        let mut d = Dev { vendor: u16::from_le_bytes([b[0], b[1]]), device: u16::from_le_bytes([b[2], b[3]]), bus: b[4], dev: b[5], func: b[6], irq: b[7], bars: [Bar::default(); 6], irq_mode, dma_confined };
        for i in 0..6 {
            let (base, l) = (u64_at(&b, 8 + i * 16), u64_at(&b, 16 + i * 16));
            d.bars[i] = Bar { base, len: l & !(1 << 63), mem: l >> 63 == 0 && l != 0 };
        }
        Some(d)
    }
    pub fn cfg_read(off: u8) -> u32 { syscall(SYS_CFG, off as u64, u64::MAX) as u32 }
    pub fn cfg_write(off: u8, v: u32) -> bool { syscall(SYS_CFG, off as u64, v as u64) == 0 }
    /// One I/O port of the driver's own device (an I/O BAR): `width` 1, 2 or 4 bytes. None if refused.
    pub fn pio_read(port: u16, width: u64) -> Option<u32> { match syscall4(super::sysabi::SYS_PIO, port as u64, width, 0, 0) { u64::MAX => None, v => Some(v as u32) } }
    pub fn pio_write(port: u16, width: u64, v: u32) -> bool { syscall4(super::sysabi::SYS_PIO, port as u64, width | super::sysabi::PIO_WRITE, v as u64, 0) == 0 }
    /// Maps memory BAR `i` (uncached); returns its address in this process.
    pub fn map_bar(i: usize) -> Option<u64> { match syscall(SYS_MAP, i as u64, 0) { 0 | u64::MAX => None, a => Some(a) } }
    /// Zeroed, physically contiguous memory: (address here, physical address for the device).
    pub fn dma(pages: usize) -> Option<(u64, u64)> {
        match syscall(SYS_DMA, pages as u64, 0) { 0 | u64::MAX => None, va => Some((va, phys(va))) }
    }
    pub fn phys(va: u64) -> u64 { syscall(SYS_PHYS, va, 0) }
    /// Maps the desktop's screen buffer: (address, width, height); 32-bit BGRX pixels, rows packed.
    pub fn screen() -> Option<(u64, u32, u32)> {
        let mut b = [0u8; 16];
        if syscall(SYS_SCREEN, 0, b.as_mut_ptr() as u64) != 0 { return None; }
        Some((u64_at(&b, 0), u32::from_le_bytes([b[8], b[9], b[10], b[11]]), u32::from_le_bytes([b[12], b[13], b[14], b[15]])))
    }
    /// Maps the screen buffer with its row stride: (address, width, height, stride in pixels). Rows beyond the
    /// width leave room for an extended display (docs/GRAPHICS.md).
    pub fn screen_strided() -> Option<(u64, u32, u32, u32)> {
        let mut b = [0u8; 24];
        if syscall(SYS_SCREEN, 6, b.as_mut_ptr() as u64) != 0 { return None; }
        let rd = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        Some((u64_at(&b, 0), rd(8), rd(12), rd(16).max(rd(8))))
    }
    pub enum Damage { Nothing, Rect(u32, u32, u32, u32), Reset,
        /// Test images: the driver is to act as if its device had stopped answering.
        Drill }
    /// The area the desktop drew since the last call (or Reset after wake from sleep).
    pub fn damage() -> Damage {
        match syscall(SYS_SCREEN, 1, 0) {
            0 => Damage::Nothing,
            u64::MAX => Damage::Nothing,
            r if r >> 63 == 1 => Damage::Reset,
            r => Damage::Rect(r as u32 & 0xFFFF, (r >> 16) as u32 & 0xFFFF, (r >> 32) as u32 & 0xFFFF, (r >> 48) as u32 & 0xFFFF),
        }
    }
    /// The next damaged rectangle, one at a time (op 3); together they cover what [`damage`] would report as
    /// one rectangle, so a driver sends the device less.
    pub fn damage_next() -> Damage {
        match syscall(SYS_SCREEN, 3, 0) {
            0 => Damage::Nothing,
            u64::MAX => Damage::Nothing,
            r if r == 1 << 63 | 1 => Damage::Drill,
            r if r >> 63 == 1 => Damage::Reset,
            r => Damage::Rect(r as u32 & 0xFFFF, (r >> 16) as u32 & 0xFFFF, (r >> 32) as u32 & 0xFFFF, (r >> 48) as u32 & 0xFFFF),
        }
    }
    /// Tells the kernel the screen is now on the display.
    pub fn shown() { syscall(SYS_SCREEN, 2, 0); }
    /// GPU layers: tells the kernel whether this driver blends the layer over the screen (op 7).
    pub fn layers_on(on: bool) -> bool { syscall(SYS_SCREEN, 7, !on as u64) == 0 }
    /// Maps the GPU layer buffer (op 10): (address, room in pixels). A header page (`video::layer` in the kernel:
    /// generation, on, x, y, width, height, pixel generation), then the pixels.
    pub fn layer_buffer() -> Option<(u64, u64)> {
        let mut b = [0u8; 16];
        if syscall(SYS_SCREEN, 10, b.as_mut_ptr() as u64) != 0 { return None; }
        Some((u64_at(&b, 0), u64_at(&b, 8)))
    }
    /// GPU workers (op 12): `block` is DMA memory laid out as `abi/gpubox.rs` says, and their windows begin at byte `at` of the
    /// device's memory in BAR `bar`. False: the kernel will not have it.
    pub fn gpu_offer(block: u64, bar: u64, at: u64) -> bool { at % 4096 == 0 && syscall4(SYS_SCREEN, 12, block, at | bar, 0) == 0 }
    /// There is no more room for workers.
    pub fn gpu_withdraw() { syscall(SYS_SCREEN, 12, 0); }
    /// Wakes the worker in slot `slot` (op 13).
    pub fn gpu_done(slot: usize) { syscall(SYS_SCREEN, 13, slot as u64); }
    /// Display hot plug: reports that a monitor was connected to (with its size) or disconnected from `output`.
    /// For a connected one the kernel asks devd what it shows; `display_answer` gives the answer.
    pub fn display_changed(output: u32, connected: bool, w: u32, h: u32) {
        let op = 4 | (output as u64 & 0xFF) << 8 | (connected as u64) << 16 | (w as u64 & 0xFFFF) << 24 | (h as u64 & 0xFFFF) << 40;
        syscall(SYS_SCREEN, op, 0);
    }
    /// What the monitor on `output` says about itself: the first block of its EDID, eight bytes at a time, in order.
    pub fn display_says(output: u32, block: &[u64; 16]) {
        for (at, v) in block.iter().enumerate() { syscall(SYS_SCREEN, 11 | (output as u64 & 0xFF) << 8 | (at as u64) << 16, *v); }
    }
    /// What a newly connected monitor shows, as devd chose (`display_answer`).
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Show { Mirror, Dark, Extend(u32) }
    /// The answer word: Extend carries the x of the output's column in the screen buffer (bits 8-31), right
    /// of the primary output (docs/GRAPHICS.md).
    fn show_of(v: u64) -> Option<Show> {
        if v == u64::MAX { return None; }
        match v & 0xFF { 1 => Some(Show::Mirror), 2 => Some(Show::Dark), 3 => Some(Show::Extend((v >> 8) as u32 & 0xFF_FFFF)), _ => None }
    }
    /// devd's answer about the monitor on `output`: None while it is pending; Mirror shows the desktop, Extend
    /// a column of the screen buffer, Dark nothing. Also Dark when nothing was asked.
    /// A new answer about `output` while it already shows something (the user switched its role with the
    /// `display` shell call): None when there is none.
    pub fn display_new_answer(output: u32) -> Option<Show> {
        show_of(syscall(SYS_SCREEN, 5 | (output as u64 & 0xFF) << 8, 0))
    }
    pub fn display_answer(output: u32) -> Option<Show> {
        match syscall(SYS_SCREEN, 5 | (output as u64 & 0xFF) << 8, 0) { 0 => None, v => Some(show_of(v).unwrap_or(Show::Dark)) }
    }

    #[inline(always)] pub fn rd8(a: u64) -> u8 { unsafe { core::ptr::read_volatile(a as *const u8) } }
    #[inline(always)] pub fn rd16(a: u64) -> u16 { unsafe { core::ptr::read_volatile(a as *const u16) } }
    #[inline(always)] pub fn rd32(a: u64) -> u32 { unsafe { core::ptr::read_volatile(a as *const u32) } }
    #[inline(always)] pub fn wr8(a: u64, v: u8) { unsafe { core::ptr::write_volatile(a as *mut u8, v) } }
    #[inline(always)] pub fn wr16(a: u64, v: u16) { unsafe { core::ptr::write_volatile(a as *mut u16, v) } }
    #[inline(always)] pub fn wr32(a: u64, v: u32) { unsafe { core::ptr::write_volatile(a as *mut u32, v) } }
    #[inline(always)] pub fn rd64(a: u64) -> u64 { rd32(a) as u64 | (rd32(a + 4) as u64) << 32 }
    #[inline(always)] pub fn wr64(a: u64, v: u64) { wr32(a, v as u32); wr32(a + 4, (v >> 32) as u32); }
}

/// Helpers for services supervised by initd: readiness, endpoints, and the clients init introduced.
pub mod svc {
    use super::*;

    /// Init's answers (`initd/src/aurora.rs` has the full protocol): (verb, endpoint, last word).
    fn parse(msg: &[u8]) -> Option<(&str, &str, &str)> {
        let s = core::str::from_utf8(msg).ok()?.trim();
        let mut w = s.splitn(3, ' ');
        Some((w.next()?, w.next()?, w.next()?))
    }

    /// A message buffer: the sender's pid (4 bytes), then up to `MSG_MAX` bytes.
    pub type Buf = [u8; 4 + sysabi::MSG_MAX];

    /// Sends to `to`, waiting up to a second while its mailbox (4 messages) is full.
    pub fn send_retry(to: u32, msg: &[u8]) -> bool {
        for _ in 0..50 {
            match msg_send(to, msg) { Ok(()) => return true, Err(Errno::Again) => sleep(20), Err(_) => return false }
        }
        false
    }

    /// Tells init the service is up (`ready = "notify"` units).
    pub fn ready() -> bool { send_retry(parent() as u32, b"ready") }

    /// Asks init for `endpoint` and waits up to `ms` for the answer: the owner's pid, or why not. Other
    /// messages that arrive meanwhile are dropped (call this before serving).
    pub fn connect(endpoint: &str, ms: u64) -> Result<u32, &'static str> {
        let init = parent() as u32;
        let mut req = [0u8; sysabi::MSG_MAX];
        let msg = b"connect ";
        let k = (msg.len() + endpoint.len()).min(req.len());
        req[..msg.len()].copy_from_slice(msg);
        req[msg.len()..k].copy_from_slice(&endpoint.as_bytes()[..k - msg.len()]);
        if !send_retry(init, &req[..k]) { return Err("init cannot be reached"); }
        let mut b: Buf = [0; 4 + sysabi::MSG_MAX];
        let t0 = uptime_ms();
        loop {
            let left = ms.saturating_sub(uptime_ms() - t0);
            if left == 0 { return Err("no answer from init"); }
            let Ok((from, n)) = msg_recv_wait(&mut b, left) else { return Err("no answer from init") };
            if from != init { continue; }
            match parse(&b[4..4 + n]) {
                Some(("granted", e, owner)) if e == endpoint => return owner.parse().map_err(|_| "bad answer from init"),
                Some(("refused", e, _)) if e == endpoint => return Err("refused by init"),
                _ => {}
            }
        }
    }

    fn join(parts: &[&str], out: &mut [u8; sysabi::MSG_MAX]) -> usize {
        let mut n = 0;
        for (i, p) in parts.iter().enumerate() {
            if i > 0 && n < out.len() { out[n] = b' '; n += 1; }
            for &c in p.as_bytes() { if n < out.len() { out[n] = c; n += 1; } }
        }
        n
    }

    /// Sends `parts` joined by spaces to `to` (cut at `MSG_MAX`).
    pub fn send(to: u32, parts: &[&str]) -> bool {
        let mut out = [0u8; sysabi::MSG_MAX];
        let n = join(parts, &mut out);
        msg_send(to, &out[..n]).is_ok()
    }

    /// Like [`send`], waiting up to a second while the receiver's mailbox is full.
    pub fn send_wait(to: u32, parts: &[&str]) -> bool {
        let mut out = [0u8; sysabi::MSG_MAX];
        let n = join(parts, &mut out);
        send_retry(to, &out[..n])
    }

    /// The processes init introduced for this service's endpoints (oldest dropped past 32).
    pub struct Clients { pids: [u32; 32], next: usize }
    impl Clients {
        pub const fn new() -> Self { Clients { pids: [0; 32], next: 0 } }
        /// Handles a message from init: true when it introduced a client to one of `endpoints`.
        pub fn from_init(&mut self, msg: &[u8], endpoints: &[&str]) -> Option<u32> {
            match parse(msg) {
                Some(("client", endpoint, client)) if endpoints.contains(&endpoint) => {
                    let client: u32 = client.parse().ok()?;
                    if !self.contains(client) { self.pids[self.next % 32] = client; self.next += 1; }
                    Some(client)
                }
                _ => None,
            }
        }
        pub fn contains(&self, pid: u32) -> bool { pid != 0 && self.pids.contains(&pid) }
        pub fn forget(&mut self, pid: u32) { for p in self.pids.iter_mut() { if *p == pid { *p = 0; } } }
    }

    /// Answers init's health check: true if `msg` (from init) was `ping`, which this answers with `pong`.
    /// A service with a `[health]` section calls it for every message from init.
    pub fn answer_ping(msg: &[u8]) -> bool {
        if text(msg) != Some("ping") { return false; }
        let _ = msg_send(parent() as u32, b"pong");
        true
    }

    /// Whether a message from `from` is init asking this service to finish and exit: it does so for a unit with a
    /// `[stop]` section, and ends the process when the grace is over.
    pub fn asked_to_stop(from: u32, msg: &[u8]) -> bool { from != 0 && from as u64 == parent() && text(msg) == Some("stop") }

    /// Saves an entry of this service's restart-safe state with init (`value` empty deletes it). Keys are up to
    /// 32 characters without spaces, values up to 72. Init keeps the entries while it runs, across restarts of
    /// the service; [`restore`] reads them back.
    pub fn stash(key: &str, value: &str) -> bool { if value.is_empty() { send_wait(parent() as u32, &["stash", key]) } else { send_wait(parent() as u32, &["stash", key, value]) } }

    /// Reads back this service's saved state, calling `f(key, value)` for each entry; returns how many there
    /// were. Call it at start, before serving (other messages that arrive meanwhile are dropped).
    pub fn restore(mut f: impl FnMut(&str, &str)) -> usize {
        let init = parent() as u32;
        let mut b: Buf = [0; 4 + sysabi::MSG_MAX];
        for n in 0..64u32 {
            let mut num = [0u8; 10];
            let mut k = num.len();
            let mut v = n;
            loop { k -= 1; num[k] = b'0' + (v % 10) as u8; v /= 10; if v == 0 { break; } }
            let digits = core::str::from_utf8(&num[k..]).unwrap_or("0");
            if !send_wait(init, &["restore", digits]) { return n as usize; }
            let t0 = uptime_ms();
            loop {
                let left = 1000u64.saturating_sub(uptime_ms() - t0);
                if left == 0 { return n as usize; }
                let Ok((from, len)) = msg_recv_wait(&mut b, left) else { return n as usize };
                if from != init { continue; }
                let Some(t) = text(&b[4..4 + len]) else { continue };
                if t.starts_with("stash-end") { return n as usize; }
                let mut w = t.splitn(4, ' ');
                if let (Some("stash"), Some(i), Some(key), Some(val)) = (w.next(), w.next(), w.next(), w.next()) {
                    if i == digits { f(key, val); break; }
                }
            }
        }
        64
    }

    /// Printable text of a message, or None.
    pub fn text(msg: &[u8]) -> Option<&str> {
        let s = core::str::from_utf8(msg).ok()?.trim();
        s.chars().all(|c| !c.is_control()).then_some(s)
    }
}
