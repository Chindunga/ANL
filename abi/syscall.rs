//! AuroraOS system-call table and error codes, shared by the kernel, the
//! user-mode runtime and the shell's `syscalls` listing.
//!
//! Calling convention: `int 0x80`, number in rax, arguments in rdi, rsi, rdx,
//! r10, result in rax. Older calls (0x42..0x6a and the 0x80 driver range)
//! keep their historic `u64::MAX` failure value. Calls added in ABI 1.1 return
//! a negative errno (two's complement) on failure: see [`is_error`].
#![allow(dead_code)]
// Included with `#[path]` by crates that may also allow dead code on the module itself.
#![allow(clippy::duplicated_attributes)]

/// Minor version of the console ABI that this table describes (ABI 1.x).
pub const ABI_MINOR: u32 = 46;

/// Who may issue a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who { Any, Driver, Kernel }

/// Subsystem a call belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class { Process, Time, Memory, Ipc, Console, Service, Driver }

impl Class {
    pub const fn label(self) -> &'static str {
        match self {
            Class::Process => "process", Class::Time => "time", Class::Memory => "memory", Class::Ipc => "ipc",
            Class::Console => "console", Class::Service => "service", Class::Driver => "driver",
        }
    }
}

pub struct Sys { pub nr: u64, pub name: &'static str, pub args: &'static str, pub class: Class, pub who: Who, pub about: &'static str }

pub const SYS_UP: u64 = 0x42;
pub const SYS_SAY: u64 = 0x49;
pub const SYS_END: u64 = 0x62;
pub const SYS_PID: u64 = 0x64;
pub const SYS_YIELD: u64 = 0x65;
pub const SYS_SLEEP: u64 = 0x66;
pub const SYS_READ: u64 = 0x67;
/// Longest request of `SYS_CALL` in bytes: a 16 KiB piece for a connection or an open file, and what goes before it. It
/// was 8 KiB until ABI 1.28, and still is for `SYS_CALL_ASYNC`, whose requests wait in the kernel (`CALL_ASYNC_MAX`).
pub const CALL_REQUEST_MAX: usize = NET_CHUNK_MAX + 1024;
pub const CALL_ASYNC_MAX: usize = 8192;
pub const SYS_CALL: u64 = 0x68;
pub const SYS_CPU: u64 = 0x69;
pub const SYS_CONSOLE_ABI: u64 = 0x6a;
// ABI 1.1: process identity, clocks, anonymous memory and messages.
pub const SYS_GETID: u64 = 0x70;
pub const SYS_CLOCK: u64 = 0x71;
pub const SYS_MEM_GROW: u64 = 0x72;
pub const SYS_MEM_INFO: u64 = 0x73;
pub const SYS_MSG_SEND: u64 = 0x74;
pub const SYS_MSG_RECV: u64 = 0x75;
pub const SYS_GETRANDOM: u64 = 0x76;
pub const SYS_KILL: u64 = 0x77;
pub const SYS_MEM_SHRINK: u64 = 0x78;
pub const SYS_SPAWN: u64 = 0x79;
/// `spawn` flag (ABI 1.5): the name is an absolute path to a signed program or package file (up to `PATH_MAX` bytes),
/// read with the caller's access rights.
pub const SPAWN_PATH: u64 = 1;
/// `spawn` flag (ABI 1.6): move the caller's handle given as the fourth argument into the child, as its handle 0.
pub const SPAWN_HANDLE: u64 = 2;
pub const PATH_MAX: u64 = 255;
/// Largest program file `spawn` will read.
pub const SPAWN_FILE_MAX: u64 = 4 << 20;
/// `spawn` flag (ABI 1.13): the fifth and sixth arguments are an argument block and its length (at most
/// `ARGS_MAX`). The block holds entries separated by NUL bytes: the arguments, then an empty entry, then the
/// environment as `NAME=value` entries. The child reads it with `args`.
pub const SPAWN_ARGS: u64 = 4;
/// `spawn` flag (ABI 1.19): the child starts stopped, as if by `SIGSTOP`, so the parent can set its `limit`s before
/// its first instruction; `SIGCONT` starts it.
pub const SPAWN_STOPPED: u64 = 8;
pub const ARGS_MAX: u64 = 4096;
pub const SYS_WAIT: u64 = 0x7a;
pub const SYS_THREAD: u64 = 0x7b;
pub const SYS_FUTEX: u64 = 0x7c;
pub const SYS_SETPRIO: u64 = 0x7d;
pub const SYS_AFFINITY: u64 = 0x7e;
pub const SYS_RLIMIT_CPU: u64 = 0x7f;
pub const SYS_SET_TLS: u64 = 0x90;
// ABI 1.4: memory mappings, shared memory and memory statistics.
pub const SYS_MMAP: u64 = 0x91;
pub const SYS_MUNMAP: u64 = 0x92;
pub const SYS_MPROTECT: u64 = 0x93;
pub const SYS_SHM_OPEN: u64 = 0x94;
pub const SYS_SHM_UNLINK: u64 = 0x95;
pub const SYS_MEM_STAT: u64 = 0x96;
/// Compresses the caller's own idle anonymous pages into the in-memory swap; they come back on the next touch.
pub const SYS_PAGEOUT: u64 = 0x97;
/// The service manager publishes its unit table (ABI 1.5); only initd may call it.
pub const SYS_SVC_REPORT: u64 = 0x98;
/// Largest unit table `svc_report` keeps, in bytes.
pub const SVC_REPORT_MAX: usize = 2048;
/// `svc_report` third argument (ABI 1.19): what is published. `SVC_TABLE` (0, the only kind before 1.19) is the
/// unit table; `SVC_DETAIL` the per-unit details (state, starts, health, limits, crash history), at most
/// `SVC_DETAIL_MAX` bytes, one block per unit starting with a line `unit <name>`.
pub const SVC_TABLE: u64 = 0;
pub const SVC_DETAIL: u64 = 1;
pub const SVC_DETAIL_MAX: usize = 16384;
/// Since ABI 1.27: `SVC_KEEP` hands the kernel up to `SVC_KEEP_MAX` bytes to keep in memory (the services' saved
/// state), `SVC_KEPT` reads back up to `len` of those kept last into `ptr` and returns how many there are. They
/// outlive the service manager, not the boot; the kernel does not look inside.
pub const SVC_KEEP: u64 = 2;
pub const SVC_KEPT: u64 = 3;
pub const SVC_KEEP_MAX: usize = 32768;
/// Signals (ABI 1.5): `sigaction(sig, handler, trampoline)` returns the previous handler.
pub const SYS_SIGACTION: u64 = 0x99;
/// Ends a signal handler: restores the frame the kernel saved on the user stack.
pub const SYS_SIGRETURN: u64 = 0x9a;
/// `setpgid(pid, pgid)`: pid 0 is the caller, pgid 0 makes a new group led by pid.
pub const SYS_SETPGID: u64 = 0x9b;
/// `setsid()`: a new session and group led by the caller; returns the session id.
pub const SYS_SETSID: u64 = 0x9c;
/// nice(pid, value) (ABI 1.5): value -20..=19 as two's complement; returns the old value plus 20.
pub const SYS_NICE: u64 = 0x9d;
/// msync(addr): writes a `MAP_WRITEBACK` file mapping starting at `addr` back to its original live pathname; returns the bytes synchronized (ABI 1.5). Deleted/renamed files and removed mounts return `NoEnt` even if the name was reused. `MAP_SHARED` and `MAP_WRITEBACK` are currently restricted to native AuraFS; foreign volumes still support private file mappings.
pub const SYS_MSYNC: u64 = 0x9e;
// ABI 1.6: channels with endpoints, handles and capability transfer, and a wait across several sources.
pub const SYS_CHAN_CREATE: u64 = 0x9f;
pub const SYS_CHAN_WRITE: u64 = 0xa0;
pub const SYS_CHAN_READ: u64 = 0xa1;
pub const SYS_CHAN_WAIT: u64 = 0xa2;
pub const SYS_HANDLE_CLOSE: u64 = 0xa3;
/// Largest channel message, handles one message may carry, messages queued per direction.
pub const CHAN_MSG_MAX: usize = 4096;
pub const CHAN_HANDLES_MAX: usize = 4;
pub const CHAN_DEPTH: usize = 16;
/// Handles one process may hold, channels in the system, handles one `chan_wait` may watch.
pub const HANDLES_MAX: usize = 64;
pub const CHANNELS_MAX: usize = 256;
/// Bytes all channel, pipe and socket queues may hold together, and what one account (uid 1000 and up) may have
/// queued at once (ABI 1.18). A write past either gets `Again`, like a full queue. A message costs its length
/// plus `IPC_MSG_COST`.
pub const IPC_BYTES_MAX: usize = 16 << 20;
pub const IPC_USER_BYTES: usize = 4 << 20;
pub const IPC_MSG_COST: usize = 64;
pub const WAIT_MAX: usize = 8;
/// In a `chan_wait` set: the process's own message queue (`msg_send`/`msg_recv`).
pub const WAIT_MAILBOX: u32 = u32::MAX;
// ABI 1.7: pipes and local (Unix-domain style) sockets, on the same handles as channels. `chan_write` and
// `chan_read` move bytes on them: a write returns the bytes taken (as many as fit), a read the bytes read.
pub const SYS_PIPE_CREATE: u64 = 0xa4;
pub const SYS_SOCK_LISTEN: u64 = 0xa5;
pub const SYS_SOCK_CONNECT: u64 = 0xa6;
pub const SYS_SOCK_ACCEPT: u64 = 0xa7;
/// `sock_listen` flag: any user may connect (otherwise the listener's user and the admin).
pub const SOCK_PUBLIC: u64 = 1;
/// Largest local socket name, connections a listener holds before `connect` gets `Again`.
pub const SOCK_NAME_MAX: usize = 64;
pub const SOCK_BACKLOG: usize = 8;
/// `restrict(allow, flags)` (ABI 1.7): the system-call filter. A process keeps only the groups of calls in
/// `allow` that it still has (the set can only shrink); threads share it and children inherit it. A call outside
/// the set returns `Perm`, or with `RESTRICT_KILL` ends the process with `EXIT_SYSCALL_DENIED`. Returns the set
/// now in force.
pub const SYS_RESTRICT: u64 = 0xa8;
/// Console text: `say`, `read`.
pub const ALLOW_CONSOLE: u32 = 1 << 0;
/// Memory: anonymous and shared-memory mappings, `mem_grow`, `mem_shrink`, `shm_*`, `pageout`, `set_tls`.
pub const ALLOW_MEMORY: u32 = 1 << 1;
/// Files and the system service: `call`, `mmap` with `MAP_FILE`, `msync`, `spawn` with `SPAWN_PATH`.
pub const ALLOW_FILES: u32 = 1 << 2;
/// New processes and threads: `spawn`, `thread`.
pub const ALLOW_PROC: u32 = 1 << 3;
/// Acting on processes: `kill`, `sigaction`, `setpgid`, `setsid`, `nice`, `setprio`, `affinity`.
pub const ALLOW_SIGNAL: u32 = 1 << 4;
/// Messages, channels and pipes: `msg_*`, `chan_*`, `handle_close`, `pipe_create`.
pub const ALLOW_IPC: u32 = 1 << 5;
/// Local sockets: `sock_listen`, `sock_connect`, `sock_accept`.
pub const ALLOW_SOCKET: u32 = 1 << 6;
/// The service manager's `svc_report`.
pub const ALLOW_SERVICE: u32 = 1 << 7;
/// Device driver calls (for processes the kernel granted a device).
pub const ALLOW_DRIVER: u32 = 1 << 8;
/// Network connections through the system service: the `CALL_NET_*` calls (ABI 1.16). They go through `call`,
/// so a process needs `ALLOW_FILES` as well.
pub const ALLOW_NET: u32 = 1 << 9;
/// Every group; the set a process starts with.
pub const ALLOW_ALL: u32 = (1 << 10) - 1;
/// Profiles: pure computation that prints; a filter that also talks through the handles it was given; a local
/// server that also takes socket connections.
pub const PROFILE_COMPUTE: u32 = ALLOW_CONSOLE | ALLOW_MEMORY;
pub const PROFILE_FILTER: u32 = PROFILE_COMPUTE | ALLOW_IPC;
pub const PROFILE_SERVER: u32 = PROFILE_FILTER | ALLOW_SOCKET;
/// `restrict` flag: a call outside the set ends the process instead of returning `Perm`. Cannot be undone.
pub const RESTRICT_KILL: u64 = 1;
/// Exit code of a process ended by its filter (minus the POSIX SIGSYS number).
pub const EXIT_SYSCALL_DENIED: i64 = -31;
/// The `getid` selector for the filter: the allowed groups, with bit 63 set in kill mode.
pub const ID_ALLOW: u64 = 9;

/// `abi_query(nr)` (ABI 1.7): the minor ABI version that added call `nr`, with its filter group in bits 32 and
/// up; `NoSys` if this kernel has no such call. Lets a program test for a call instead of comparing versions.
pub const SYS_ABI_QUERY: u64 = 0xa9;
/// `call_async(req, len, handle, tag)` (ABI 1.7): hands a request to the system service without waiting. The
/// answer arrives later as a message on the channel whose end `handle` is (the kernel writes it through that
/// end, so it reaches the other one): `tag` (u32), the answer's full length (u32), then up to
/// `AIO_REPLY_MAX` bytes of it. At most `AIO_MAX` requests of one process are outstanding (`Again` beyond).
pub const SYS_CALL_ASYNC: u64 = 0xaa;
pub const AIO_MAX: usize = 8;
pub const AIO_REPLY_MAX: usize = CHAN_MSG_MAX - 8;
/// `call_cancel(handle, tag)` (ABI 1.26): withdraws the oldest `call_async` request the process sent with this
/// handle and tag. 0: nothing was done for it, nothing will be, and no answer comes. That holds for a request the
/// system service has not begun, and for one that waits: for a file lock, or for a network connection. `Again`:
/// it is being carried out, which cannot be undone; its answer comes. `NoEnt`: no such request is outstanding;
/// it was answered already (the answer may be waiting to be read) or never sent.
pub const SYS_CALL_CANCEL: u64 = 0xb5;
/// `sound(op, a, b, c)` (ABI 1.38): streams of sound, which `soundd` mixes and the sound card plays (`abi/soundipc.rs`).
/// `SOUND_OPEN` (a = kind) makes a stream and returns its id, for `mmap` with `MAP_SHM`; `SOUND_CLOSE` (a = id) ends it, as the
/// end of the program does; `SOUND_KICK` (a = id) says that there is something new in it, so that `soundd` looks at once.
/// `SOUND_STATE` (a = buffer, b = its size) and `SOUND_CARD` (a = 1 to start the card, 0 to stop it, b = the `begun` this is
/// about, c = frames it has played; returns the request's number) are `soundd`'s own. Errors: `Perm`, `NoEnt` (no such stream
/// of the caller), `Again` (as many streams as there can be), `NoMem`, `Srch` (`soundd` does not run), `Fault`, `Inval`.
pub const SYS_SOUND: u64 = 0xb6;
pub const SOUND_OPEN: u64 = 0;
pub const SOUND_CLOSE: u64 = 1;
pub const SOUND_KICK: u64 = 2;
pub const SOUND_STATE: u64 = 3;
pub const SOUND_CARD: u64 = 4;
/// `helper_open(kind)` (ABI 1.40): a process of the system's that works for the caller alone, locked in so far that it can do
/// nothing but compute and answer. `HELPER_PDF`: reads and draws one PDF document (`abi/pdfipc.rs`). `HELPER_GPU` (ABI 1.46):
/// computes with the caller's shaders, on the GPU where there is one (`abi/gpuipc.rs`). Returns the handle of a
/// channel to it, and in the high 32 bits the number of the memory the two share, for `mmap` with `MAP_SHM`; no other process
/// can map that. It ends when the channel is closed or its program ends. `HELPER_MORE` (ABI 1.46), with a second argument: more
/// memory between the caller and the GPU worker at the other end of that handle (low 32 bits), so many pages (high 32 bits, at most
/// `HELPER_PAGES`). Returns its number alone. It is there until both have unmapped it; what nobody has mapped goes when the caller
/// asks for more. Errors: `Again` (as many as there can be: two workers for a program, and so much memory for a worker), `NoMem`,
/// `Inval` (an unknown kind, no such worker, no such size), `Perm` (not for the system's own processes), `NoSys` (it is not installed).
pub const SYS_HELPER: u64 = 0xb7;
pub const HELPER_PDF: u64 = 1;
pub const HELPER_GPU: u64 = 2;
pub const HELPER_MORE: u64 = 3;
pub const HELPER_PAGES: u64 = 8192;
/// `gpu_kick()` (ABI 1.46): a GPU worker (`gpud`) has put something into its box (`abi/gpubox.rs`); wakes the display driver,
/// which looks at once. Errors: `Perm` (the caller has no box), `Srch` (the driver that lent it has ended).
pub const SYS_GPU_KICK: u64 = 0xb8;
/// The `getid` selector for the address of the clock page (0 if the process has none).
pub const ID_TIME_PAGE: u64 = 10;

/// `unveil(path, len, mode)` (ABI 1.8): path limits. The first path a process names shrinks the file system it
/// can reach, through the system service, file mappings and spawn by path, to the paths it named: each covers
/// everything below it, the longest that covers a file decides, `UNVEIL_READ` and `UNVEIL_WRITE` say what may be
/// done there and mode 0 hides a part. Up to `UNVEIL_MAX` paths, absolute and plain. `unveil(0, 0, 0)` locks
/// them: nothing more can be added or changed. Threads share them and children inherit them. Errors: `Inval`
/// (bad path or mode), `Perm` (locked), `TooBig` (full). A refused file request answers `Acces`.
pub const SYS_UNVEIL: u64 = 0xab;
pub const UNVEIL_READ: u64 = 1;
pub const UNVEIL_WRITE: u64 = 2;
pub const UNVEIL_MAX: usize = 16;

/// `setuid(mode, uid)` (ABI 1.9): changes the caller's user ids. A process has a real id (who started it), an
/// effective id (whose rights it uses) and a saved id (one it may return to). `SETUID_EFFECTIVE` switches the
/// effective id to `uid`; `SETUID_ALL` sets all three to `uid`, giving up the others for good. Without admin
/// rights `uid` must be one of the three ids already held; with them (effective id 0) it may be any account.
/// Threads share the ids and children inherit them. Errors: `Perm`, `Inval` (bad mode or no such account).
pub const SYS_SETUID: u64 = 0xac;
pub const SETUID_EFFECTIVE: u64 = 0;
/// `power(op, a, b, name)` (ABI 1.10): requests to the power daemon (`powerd`), which owns the sleep and wake
/// policy. The kernel stamps each request with the caller's pid and returns a ticket; collect the answer with
/// `POWER_RESULT` (`Again` while it is on its way). Ops: `POWER_ASSERT` (a = kind `POWER_KIND_*`, b = timeout
/// in ms or 0, name = 32-byte buffer naming it; value: the assertion id), `POWER_RELEASE` (a = id),
/// `POWER_HOOK` (a = 1 to get sleep and wake notices as messages from pid 0, 0 to stop), `POWER_ACK` (a = the
/// notice's sequence number; returns 0 at once), `POWER_SET` (admin: a = value, name = key), `POWER_SLEEP`
/// (admin: a = seconds until the RTC alarm), `POWER_RESULT` (a = ticket), `POWER_STATUS` (a = buffer, b =
/// its size; copies `powerd`'s status text, returns its length). Errors: `Srch` (no power daemon), `Perm`,
/// `Again` (too many requests on their way, or no answer yet), `Inval`, `Fault`.
pub const SYS_POWER: u64 = 0xad;
/// `sigmask(how, mask)` (ABI 1.13): changes the process's blocked signals (`SIG_BLOCK` adds `mask`,
/// `SIG_UNBLOCK` removes it, `SIG_SETMASK` replaces the set) and returns the old set. A blocked signal stays
/// pending, its default action included, until it is unblocked. KILL and STOP cannot be blocked (they are
/// dropped from the set). Errors: `Inval` (unknown `how` or signal).
pub const SYS_SIGMASK: u64 = 0xae;
/// `args(buf, len)` (ABI 1.13): copies the caller's argument block (see `SPAWN_ARGS`) into `buf`, as much as
/// fits, and returns its whole length (0: none). Errors: `Fault`.
pub const SYS_ARGS: u64 = 0xaf;
/// `exec(name, len, flags, _, args, args_len)` (ABI 1.13): replaces the calling program with a signed system
/// program (`name`) or, with `SPAWN_PATH`, a signed program or package file read with the caller's rights, with
/// `SPAWN_ARGS` the argument block as for `spawn`. The process keeps its pid, parent, group, session, user,
/// handles, messages, blocked signals, filter and path limits (they only narrow); handled signals return to
/// their default. Does not return on success. Errors as `spawn`, and `Again` while the process has other threads.
pub const SYS_EXEC: u64 = 0xb0;
/// `cpu_shares(uid, shares)` (ABI 1.13): per-user fair share. The busy programs of one account share its weight
/// (default `SHARES_DEFAULT`), so an account with many of them gets no more CPU than one with a single one, within
/// a class. `shares` 0 reads the weight; setting one (`SHARES_MIN..=SHARES_MAX`) needs the admin. Returns the
/// previous weight. Errors: `Perm`, `Inval`, `NoSpc` (16 accounts with their own weight already).
pub const SYS_CPU_SHARES: u64 = 0xb1;
pub const SHARES_DEFAULT: u64 = 1024;
pub const SHARES_MIN: u64 = 16;
pub const SHARES_MAX: u64 = 16384;
pub const SIG_BLOCK: u64 = 0;
pub const SIG_UNBLOCK: u64 = 1;
pub const SIG_SETMASK: u64 = 2;
pub const POWER_ASSERT: u64 = 1;
pub const POWER_RELEASE: u64 = 2;
pub const POWER_HOOK: u64 = 3;
pub const POWER_ACK: u64 = 4;
pub const POWER_SET: u64 = 5;
pub const POWER_SLEEP: u64 = 6;
pub const POWER_RESULT: u64 = 16;
pub const POWER_STATUS: u64 = 17;
pub const POWER_KIND_IDLE: u64 = 0;
pub const POWER_KIND_SYSTEM: u64 = 1;
pub const POWER_KIND_DISPLAY: u64 = 2;
/// Requests one process may have on their way at once.
pub const POWER_PENDING_MAX: usize = 16;
pub const SETUID_ALL: u64 = 1;
/// The `getid` selectors for the real and saved user ids (ABI 1.9).
pub const ID_RUID: u64 = 12;
pub const ID_SUID: u64 = 13;
/// The `getid` selector for path limits: 0 with none, else the number of paths with bit 62 set, and bit 63
/// once they are locked.
pub const ID_VEIL: u64 = 11;

/// File locks and change watches (ABI 1.7) are requests to the system service, sent with `call` (or
/// `call_async`) like every file request: the request id, then each argument after a zero byte. The answer's
/// first line after the header is `ok`, or an error line holding the errno number and a reason.
///
/// `CALL_FLOCK` path, mode, timeout: mode `sh` (shared), `ex` (exclusive) or `un` (unlock); timeout in ms,
/// `0` to try once, `-1` to wait as long as it takes. Whole-file locks held by the process until it unlocks or
/// ends; it may convert its own lock. Waiters are served in arrival order. An exclusive lock also refuses
/// writes, removal and moves of the file by other processes through the file service. Needs read access to the
/// file. Errors: `Again` (held elsewhere, or the timeout passed), `NoEnt`, `Acces`, `Inval`.
pub const CALL_FLOCK: u8 = 0xF0;
/// `CALL_WATCH` path, handle, flags: the kernel writes a notice through channel end `handle` (so it reaches
/// the other end) for each change to `path` and, for a folder, its entries (`r` in flags: everything below).
/// Notices are `FSW_*` kind (u8), three zero bytes, a cookie (u32, pairs the two halves of a move), then the
/// absolute path. Only changes to nodes the watcher may read are sent. When the channel is full notices are
/// dropped, and `FSW_OVERFLOW` is sent once there is room. Up to 16 watches per process. Since ABI 1.37 also on
/// `/media`, for who may use the disk; if the disk or a folder above goes, the notice names what is watched.
pub const CALL_WATCH: u8 = 0xF1;
/// `CALL_UNWATCH` handle, [path]: ends the watches through `handle` (on `path`, or all of them).
pub const CALL_UNWATCH: u8 = 0xF2;
/// `CALL_ELEVATE` reason (ABI 1.9): asks the person at the screen for admin rights. The desktop shows the
/// program, its pid and `reason` (at most `ELEVATE_REASON_MAX` bytes are shown) and asks for the admin's PIN;
/// the caller waits in its call. Granted, the process's effective and saved ids become 0 (admin) and its real
/// id stays its user's, so it can drop the rights with `setuid` and take them back from the saved id. Refused
/// for installed apps, processes with a system-call filter, processes of anyone but the signed-in user, and a
/// process already refused once. Errors: `Perm` (refused, or nobody answered within 120 s), `Again` (another
/// request of this process is waiting). Every request and answer goes to the audit log.
pub const CALL_ELEVATE: u8 = 0xF3;
pub const ELEVATE_REASON_MAX: usize = 120;
/// Byte-stream file access through the system service (ABI 1.11), so programs can work on binary files without
/// the kernel interpreting them. `CALL_OPEN` path, mode: mode `r` (read), `w` (replace) or `a` (append); answers
/// `ok <file> <size>`. A file opened for reading stays what it was then, also after it was changed or removed; a
/// write shows when the file is closed, all of it at once, so readers never see half a write. The same
/// checks as `read` (for `r`) or `put` (for `w` and `a`) apply: permissions, labels, path limits, app permissions
/// and other processes' exclusive locks. At most `FILE_OPEN_MAX` files per process, `FILE_BYTES_MAX` bytes each. On
/// an AuraFS volume a file may be longer, to be read (only the parts asked for are) and to be replaced (what is
/// written goes to the disk as it comes); what is added with `a` at one time may not. Errors: `NoEnt`, `Acces`,
/// `Inval`, `Again` (too many open), `TooBig`.
pub const CALL_OPEN: u8 = 0xF4;
/// `CALL_FREAD` file, offset, len: answers `ok <n>`, a newline, then `n` raw bytes (at most `FILE_CHUNK_MAX`).
pub const CALL_FREAD: u8 = 0xF5;
/// `CALL_FWRITE` file, then the raw bytes (the rest of the request after the zero byte that ends `file`): adds
/// them to the end of what the file will hold. Answers `ok <total>`. Errors: `TooBig`, `NoSpc` (the disk is full; the
/// write is over and the file is as it was), `Pipe` (the volume or its key is gone), `Again` (no memory now).
pub const CALL_FWRITE: u8 = 0xF6;
/// `CALL_CLOSE` file, [`drop`]: for a write, stores the collected bytes (checks and locks are made again now), or
/// with `drop` throws them away. Answers `ok`.
/// Files a process left open are dropped, unwritten, when it ends.
pub const CALL_CLOSE: u8 = 0xF7;
/// `CALL_LIST` path (ABI 1.12): a folder's entries as data, so the program lays them out itself. Answers
/// `ok <n>`, a newline, then one record per line: kind (`d` folder, `a` app, `f` file), sphere, owner name,
/// size in bytes and name, separated by tabs (a tab or newline inside a name is sent as a space). The same
/// checks as the `look` call apply. Errors: `NoEnt`, `Acces`, `Inval`.
pub const CALL_LIST: u8 = 0xF8;
/// `CALL_STAT` path (ABI 1.12): one node's facts. Answers `ok`, a newline, then `key<TAB>value` lines: kind
/// (`folder`, `app`, `file`), sphere, owner, uid, size, blocks, extents, inode, modified (seconds since 1970), when
/// (the same as a date and time in the machine's time zone), tags (a count) and
/// one `allowed<TAB>name<TAB>r|rw` line for each account given extra access. The same checks as the `info`
/// call apply. Unknown keys are to be ignored, so more can be added. Errors: `NoEnt`, `Acces`, `Inval`.
pub const CALL_STAT: u8 = 0xF9;
/// `CALL_SURFACE` (ABI 1.15): an app window. The request is binary: `CALL_SURFACE`, an op byte, then its
/// little-endian fields. The answer has the shape of the file calls' answers: a header up to a zero byte, then
/// `ok`, `ok <id>`, or an errno and a message.
/// - `SURF_CREATE` w u16, h u16, title (UTF-8, at most `SURF_TITLE_MAX` bytes): a window whose content is
///   `w` x `h` pixels (at most `SURF_MAX_SIDE` each). Answers `ok <id>`. `NoMem` past `SURF_PER_PROCESS` for
///   the process or `SURF_MAX` in all; `Perm` if the caller is not the user at the screen; `NoSys` while
///   the desktop runs in the kernel.
/// - `SURF_COMMIT` id u32, buffer u64, count u8, then `count` rectangles (x0, y0, x1, y1 as u16; at most
///   `SURF_RECTS_MAX`): the buffer (`w` x `h` 32-bit 0x00RRGGBB pixels, `w * 4` bytes a row, in the caller's
///   memory) now shows the window's content, and these parts of it changed (none: all of it). Rectangles are
///   clipped to the surface. The desktop has taken the pixels when the call returns (the buffer is released:
///   the caller may draw into it again). `Fault` if the buffer is not readable, `NoEnt` for a surface that
///   is gone (its window was closed).
/// - `SURF_DESTROY` id u32: the window goes. Surfaces also go when their process ends.
///
///
/// The surface contract (ABI 1.21; `aurora_gfx::surfspec` holds the rules, host-tested):
/// - A surface is described by its id, its *generation*, its size and its format. The generation starts at 1
///   and goes up by one on each resize. The desktop's copy is always `w * 4` bytes a row; the caller's buffer
///   may have any stride from `w * 4` to `SURF_STRIDE_MAX` bytes, a multiple of 4.
/// - `SURF_SUBMIT` id u32, generation u32, buffer u64, stride u32, format u8, count u8, then `count`
///   rectangles as in `SURF_COMMIT`. Acquire, submit, release: the caller owns the buffer until it submits;
///   during the call the kernel reads the changed rows (the caller is blocked, so it cannot tear the picture);
///   when the call returns the buffer is the caller's again. Answers `ok <seq>`: the surface's submission
///   number (1, 2, ...). `Again` if `generation` is not the surface's (it was resized: describe it and draw
///   at the new size); `Inval` for a stride or format the surface cannot take.
/// - `SURF_RESIZE` id u32, w u16, h u16: a new size (the window follows). The content is cleared, the
///   generation goes up, and submissions for the old one are refused. Answers `ok <generation>`.
/// - `SURF_DESCRIBE` id u32: answers `ok <id> <generation> <w> <h> <format> <min stride> <submitted seq>
///   <presented seq> <percent>` (`w` x `h` in points; the percentage since ABI 1.45, see `SURF_SCALE`).
/// - `SURF_COMMIT` is a submit for the current generation with a stride of `w * 4` (the least there is) in `SURF_FMT_XRGB8888`.
///
/// Input for a surface arrives as messages from pid 0 (`msg_recv`): `SURF_MSG`, id u32, kind u8, a i32,
/// b i32 (14 bytes). Kinds: `SURF_EV_KEY` (a = the character), `SURF_EV_SPECIAL` (a = one of `SURF_KEY_*`),
/// `SURF_EV_CLICK` (a, b = the point in the content), `SURF_EV_CLOSED` (the person closed the window; the
/// surface is gone), `SURF_EV_PRESENTED` (ABI 1.21: a = the latest submission seq now on the screen, b = the
/// time it was presented, in milliseconds since boot, low 32 bits; one message per presented frame, covering
/// every submission up to `a`; a hidden window's submissions count as presented with the frame after them).
///
/// Application services (ABI 1.22, used by the SDK, `appkit` and `aurora_userland::sdk`). Each names one of
/// the caller's surfaces, so only a program with a window on the screen can use them:
/// - `SURF_NOTIFY` id u32, text (UTF-8, at most `SURF_NOTE_MAX` bytes, `title\nbody`): a notification
///   from the window's program (shown with its title). `Again` within `SURF_NOTE_GAP_MS` of the last one.
/// - `SURF_CLIP_SET` id u32, text (UTF-8, at most `SURF_CLIP_MAX` bytes): puts text on the clipboard, and
///   `SURF_CLIP_GET` id u32 answers `ok <text>`: everything after `ok ` up to the answer's final newline, the
///   text as it was put (newlines included). Only while that window has the keyboard focus (`Acces`
///   otherwise): a program in the background can neither read nor replace what the person copied.
/// - `SURF_APPEARANCE` id u32: answers `ok <dark 0|1> <accent 0xRRGGBB> <animations 0|1> <zoom percent> <language>`: the
///   person's language and formats as a tag such as `de-DE` (since ABI 1.43; more words may follow).
/// - `SURF_PLAY` id u32, path: plays a sound or video file in the system player. The caller must be able to
///   read the file itself (an app needs `files.read` there; path limits apply); `Acces` otherwise.
///
/// More input (ABI 1.22): `SURF_EV_POINTER` (a = x | y << 16 in the content, b = one of `SURF_PTR_*` | the
/// buttons held << 8; a press in the content also sends `SURF_EV_CLICK` as before; moves are sent only while
/// a button pressed in the content is held), `SURF_EV_FOCUS` (a = 1 when the window takes the keyboard
/// focus, 0 when it loses it). With `SURF_PTR_DOWN`, `b >> SURF_PTR_COUNT & 3` says how often in a row the button was pressed
/// there: 1, 2, 3, then from 1 again; 0 before ABI 1.44. The desktop counts when the presses are made, so a program that is
/// slow to get to them still knows a double click.
///
/// The mouse wheel (ABI 1.29): `SURF_EV_SCROLL` (a = x | y << 16 in the content, b = steps, down for more than 0),
/// to the window under the pointer, whether or not it has the keyboard focus.
///
/// Shift and paging (ABI 1.30): `SURF_EV_SPECIAL` for an arrow key, Home, End, Page Up or Page Down has
/// b = `SURF_MOD_SHIFT` while Shift is held (0 before), and `SURF_KEY_PAGE_UP` and `SURF_KEY_PAGE_DOWN` are sent.
///
/// Context menus (ABI 1.33): the other mouse button, pressed in the content, sends `SURF_EV_POINTER` with
/// `SURF_PTR_MENU`, and the Menu key (or Shift+F10) sends `SURF_EV_SPECIAL` with `SURF_KEY_MENU`. The program shows what
/// it has for that place, or nothing.
///
/// Dragging text (ABI 1.34): `SURF_DRAG` id u32, text (UTF-8, 1 to `SURF_CLIP_MAX` bytes) gives the desktop the text that the
/// person drags out of the window. It is taken only while the button is held that was pressed in the content (`Acces`
/// otherwise), answers `ok <number>`, and the program hears no more of that press. Over a program window's content the text
/// sends `SURF_EV_POINTER` with `SURF_PTR_OVER` (the place it would go to), and `SURF_PTR_AWAY` when it leaves or is given up.
/// Let go there, it sends `SURF_EV_DROP_TEXT` (a = the number, b = x | y << 16); `SURF_TAKE_TEXT` id u32, number (decimal text)
/// answers `ok <text>`, once. The number tells a program whether it is its own text that came back.
///
/// Drag and drop (ABI 1.23): a file dragged from Files and let go over a program window sends
/// `SURF_EV_DROP` (a = a token, b = x | y << 16 in the content). `SURF_DROP` id u32, token (decimal text)
/// answers `ok <path>` once per token, and grants the caller one read of that file: one `CALL_OPEN` for
/// reading (or `CALL_STAT`), within `SURF_DROP_GRANT_MS`, even where its permissions would not reach. Path
/// limits still apply. Tokens nobody takes are forgotten (at most `SURF_DROPS_MAX` wait per desktop).
///
/// What is in the window, for the screen reader (ABI 1.30): `SURF_ACCESS` id u32, text (UTF-8, at most
/// `SURF_ACCESS_MAX` bytes) replaces what the window's program said before. One line per control:
/// `<depth> <role> <states> <x> <y> <w> <h> <i> <n>\t<name>\t<value>`. A control of depth d + 1 is inside the one of
/// depth d before it. Roles: `label`, `button`, `checkbox`, `textfield`, `list`, `listitem`, `choice`, `slider`, `image`,
/// `menubar`, `menu`, `menuitem`, `tab`, `toolbar`, `status`, `search`. States, added up: 1 has the keyboard,
/// 2 selected, 8 checked, 16 not checked, 32 cannot be used, 64 the name and 128 the value is the person's content (it is
/// said and never logged). `i` of `n` is its place among its kind (0 0: none). The reader says the control that has
/// the keyboard whenever what it would say changes. A password's value is its length, never its characters. In a
/// `textfield` with the keyboard a `label` without a name or value is where its caret is: the magnifier follows it.
///
/// Windows of any size (ABI 1.31): `SURF_LIMITS` id u32, then the least w and h and the most w and h of the content,
/// u16 each: the person may change the window's size between them (all 0: no longer; a new window's size is fixed).
/// When they do, `SURF_EV_SIZE` (a = w | h << 16) asks the program to fill the window. It answers with `SURF_RESIZE`
/// to that size and a submission; the next event comes only then. A program that has not answered after
/// `SURF_SIZE_WAIT_MS` gets its window back at the size it had. `SURF_RETITLE` id u32, title: a new title for the
/// window, as for `SURF_CREATE`.
///
/// Menus on the bar (ABI 1.35): `SURF_MENUS` id u32, text (UTF-8, at most `SURF_MENUS_MAX` bytes) gives the window menus of its
/// own, in place of the ones it had. The bar at the top of the screen shows them while the window is in front. A line `=<title>`
/// begins a menu; each line after it is an item, `<flags>\t<name>\t<keys>`, with one digit of flags: `SURF_MENU_ON` (it can be
/// chosen), `SURF_MENU_TICK` and `SURF_MENU_PART` (it begins a new part). `<keys>` are only shown: the program sees to them. At
/// most `SURF_MENUS_N` menus of `SURF_MENUS_ITEMS` items, names of `SURF_MENU_NAME` characters; no text: no menus. Answers
/// `ok <n>`, which grows with every change. An item that was chosen sends `SURF_EV_MENU` (a = menu | item << 16, from 0; b = the
/// n of the menus it was chosen in).
///
/// Printing (ABI 1.36): `SURF_PRINT` id u32, path (from the root): the system's print sheet opens for that file. The person chooses
/// the printer there and what is asked of it, or closes it; the program is not told which. The window must have the
/// keyboard focus, and the caller must be able to read the file itself, as for `SURF_PLAY` (`Acces` otherwise). `Again` while
/// something else asks the person.
///
/// The file that shows (ABI 1.42): `SURF_DOCUMENT` id u32, path (from the root, at most `SURF_DOCUMENT_MAX` bytes; none: no file).
/// A person can have their windows opened again at the next sign-in: an installed app is started with that path then. The caller
/// must be able to read the file itself, as for `SURF_PLAY`.
///
/// Notifications with buttons (ABI 1.39): `SURF_NOTIFY_ACT` id u32, number u32, flags u8, text (UTF-8, at most `SURF_NOTE_ACT_MAX`
/// bytes). The lines of the text are the title, the body (it may be empty) and up to two buttons, 1 to `SURF_NOTE_BUTTON` characters
/// each. The number is the program's own: a notification with the same one is replaced, and no text at all takes it back (`ok`, or
/// `ok gone` when there was none any more). 0 is no number; buttons need one. Flags: `SURF_NOTE_QUIET`. A button that was pressed
/// sends `SURF_EV_NOTICE` (a = the number, b = the button from 0) and the window stays where it is; a press on the notification
/// itself brings the window to the front and sends b = -1. The notification is gone then. `Again` as for `SURF_NOTIFY`.
///
/// Screens with small pixels (ABI 1.45): sizes and places of windows count in points, and on such a screen a point is more than one
/// pixel. A program that knows nothing of it draws a pixel for each point, and the desktop enlarges its picture. `SURF_SCALE` id
/// u32, percent u16 (one of 100, 125, 150, 175, 200, 250 and 300, or 0 for what suits the screen) makes the buffer of the surface
/// so many percent larger each way, rounded up: a new generation, as after `SURF_RESIZE`, with what was shown before until
/// the program draws. Answers `ok <generation> <percent> <pixels across> <rows>`; the percentage can be less than what was asked for
/// (never more than the screen has, and less when the desktop has no memory for it). From then on the buffer, its stride
/// and the rectangles of a submission count in pixels; all else (`SURF_RESIZE`, `SURF_LIMITS`, input, `SURF_ACCESS`) stays in
/// points. When another scale suits the screen, a program that has asked is sent `SURF_EV_SCALE` (a = percent), and asks again.
pub const CALL_SURFACE: u8 = 0xFA;
pub const SURF_CREATE: u8 = 1;
pub const SURF_COMMIT: u8 = 2;
pub const SURF_DESTROY: u8 = 3;
pub const SURF_SUBMIT: u8 = 4;
pub const SURF_RESIZE: u8 = 5;
pub const SURF_DESCRIBE: u8 = 6;
/// 32-bit pixels 0x00RRGGBB (the high byte is ignored). The only format so far.
pub const SURF_FMT_XRGB8888: u8 = 1;
pub const SURF_STRIDE_MAX: u32 = 16384;
pub const SURF_MAX_SIDE: u32 = 1024;
pub const SURF_PER_PROCESS: usize = 4;
pub const SURF_MAX: usize = 16;
pub const SURF_TITLE_MAX: usize = 48;
pub const SURF_RECTS_MAX: usize = 16;
pub const SURF_MSG: u8 = 0x53;
pub const SURF_MSG_LEN: usize = 14;
pub const SURF_EV_KEY: u8 = 1;
pub const SURF_EV_SPECIAL: u8 = 2;
pub const SURF_EV_CLICK: u8 = 3;
pub const SURF_EV_CLOSED: u8 = 4;
pub const SURF_EV_PRESENTED: u8 = 5;
pub const SURF_EV_POINTER: u8 = 6;
pub const SURF_EV_FOCUS: u8 = 7;
pub const SURF_EV_DROP: u8 = 8;
pub const SURF_EV_SCROLL: u8 = 9;
pub const SURF_EV_SIZE: u8 = 10;
/// ABI 1.34.
pub const SURF_EV_DROP_TEXT: u8 = 11;
/// ABI 1.39.
pub const SURF_EV_NOTICE: u8 = 13;
/// ABI 1.45.
pub const SURF_EV_SCALE: u8 = 14;
/// ABI 1.35.
pub const SURF_EV_MENU: u8 = 12;
/// Whether the desktop sends a program events of this kind. The kernel passes on no others: a new kind goes in here too.
/// (`SURF_EV_PRESENTED` is the kernel's own.)
pub const fn surf_ev_of_desktop(kind: u8) -> bool {
    matches!(kind, SURF_EV_KEY | SURF_EV_SPECIAL | SURF_EV_CLICK | SURF_EV_CLOSED | SURF_EV_POINTER | SURF_EV_FOCUS | SURF_EV_DROP
        | SURF_EV_SCROLL | SURF_EV_SIZE | SURF_EV_DROP_TEXT | SURF_EV_MENU | SURF_EV_NOTICE | SURF_EV_SCALE)
}
pub const SURF_PTR_DOWN: i32 = 1;
/// Where the count of presses in a row begins in `b`.
pub const SURF_PTR_COUNT: i32 = 16;
pub const SURF_PTR_UP: i32 = 2;
pub const SURF_PTR_MOVE: i32 = 3;
/// The other button was pressed (ABI 1.33).
pub const SURF_PTR_MENU: i32 = 4;
/// Dragged text is over the content, or left it (ABI 1.34).
pub const SURF_PTR_OVER: i32 = 5;
pub const SURF_PTR_AWAY: i32 = 6;
pub const SURF_NOTIFY: u8 = 7;
pub const SURF_CLIP_SET: u8 = 8;
pub const SURF_CLIP_GET: u8 = 9;
pub const SURF_APPEARANCE: u8 = 10;
pub const SURF_PLAY: u8 = 11;
pub const SURF_DROP: u8 = 12;
pub const SURF_ACCESS: u8 = 13;
pub const SURF_LIMITS: u8 = 14;
pub const SURF_RETITLE: u8 = 15;
/// ABI 1.34.
pub const SURF_DRAG: u8 = 16;
pub const SURF_TAKE_TEXT: u8 = 17;
/// ABI 1.35.
pub const SURF_MENUS: u8 = 18;
/// ABI 1.36.
pub const SURF_PRINT: u8 = 19;
/// ABI 1.39.
pub const SURF_NOTIFY_ACT: u8 = 20;
/// ABI 1.42.
pub const SURF_DOCUMENT: u8 = 21;
pub const SURF_DOCUMENT_MAX: usize = 1024;
/// ABI 1.45.
pub const SURF_SCALE: u8 = 22;
/// In the flags of `SURF_NOTIFY_ACT`: without the notification sound, as the program makes one of its own.
pub const SURF_NOTE_QUIET: u8 = 1;
/// Characters of a button's word, and the bytes of all of a notification with buttons.
pub const SURF_NOTE_BUTTON: usize = 16;
pub const SURF_NOTE_ACT_MAX: usize = 320;
pub const SURF_MENUS_MAX: usize = 4096;
pub const SURF_MENUS_N: usize = 8;
pub const SURF_MENUS_ITEMS: usize = 32;
pub const SURF_MENU_NAME: usize = 48;
pub const SURF_MENU_ON: u8 = 1;
pub const SURF_MENU_TICK: u8 = 2;
pub const SURF_MENU_PART: u8 = 4;
pub const SURF_SIZE_WAIT_MS: u64 = 1000;
/// Longest description `SURF_ACCESS` takes, in bytes.
pub const SURF_ACCESS_MAX: usize = 4096;
pub const SURF_DROP_GRANT_MS: u64 = 60_000;
pub const SURF_DROPS_MAX: usize = 8;
pub const SURF_NOTE_MAX: usize = 160;
pub const SURF_NOTE_GAP_MS: u64 = 1000;
/// 2048 before ABI 1.31.
pub const SURF_CLIP_MAX: usize = 16 * 1024;
pub const SURF_KEY_ENTER: i32 = 1;
pub const SURF_KEY_BACKSPACE: i32 = 2;
pub const SURF_KEY_ESCAPE: i32 = 3;
pub const SURF_KEY_UP: i32 = 4;
pub const SURF_KEY_DOWN: i32 = 5;
pub const SURF_KEY_LEFT: i32 = 6;
pub const SURF_KEY_RIGHT: i32 = 7;
pub const SURF_KEY_TAB: i32 = 8;
/// ABI 1.22: more keys for program windows. `SURF_KEY_CTRL` | a letter is that letter with Ctrl held; since ABI 1.37 digits and signs
/// (`!` to `~`) come so too, digits, `-` and `=` by their place on the keyboard.
pub const SURF_KEY_BACKTAB: i32 = 9;
pub const SURF_KEY_HOME: i32 = 10;
pub const SURF_KEY_END: i32 = 11;
pub const SURF_KEY_DELETE: i32 = 12;
pub const SURF_KEY_CTRL: i32 = 0x1000;
/// ABI 1.30.
pub const SURF_KEY_PAGE_UP: i32 = 13;
pub const SURF_KEY_PAGE_DOWN: i32 = 14;
/// The Menu key (ABI 1.33).
pub const SURF_KEY_MENU: i32 = 15;
/// In b of a `SURF_EV_SPECIAL` that moves (ABI 1.30): Shift was held.
pub const SURF_MOD_SHIFT: i32 = 1;
/// `CALL_NET_OPEN` proto, host, port (ABI 1.16): a network connection. `proto` is `tcp` (a stream to the
/// host) or `udp` (datagrams to and from that one host and port). `host` is an IPv4 address, an IPv6 address
/// (`fec0::2` or `[fec0::2]`; not unspecified, loopback or multicast) or a name (its A records, else its AAAA
/// records). Peers on IPv6 are written `[address]:port`. Answers `ok <id>` at once: a TCP connection may still be opening, so the state comes
/// with each `CALL_NET_RECV`. Needs `ALLOW_NET` (and `ALLOW_FILES` for the call itself); an app needs the
/// `network` permission. The firewall's outbound rules apply. At most `NET_OPEN_MAX` per process and
/// `NET_SOCKS_MAX` in all. Errors: `Perm` (the filter lacks `ALLOW_NET`), `Acces` (an app without the
/// `network` permission), `Inval`, `NoEnt` (name not found), `Again` (too many open), `Pipe` (no network).
///
/// With `host` `*` (ABI 1.17) it listens on `port` of every address instead, and the firewall lets
/// connections to the port in while it does. A TCP listener takes connections: `CALL_NET_RECV` on it answers
/// `ok 0 listening`, or `ok <n> accepted` with the text `<id> <address>:<port>` of a new connection (it counts
/// towards the limits; none is taken while the process is at its limit). A UDP listener takes datagrams from
/// anyone: `CALL_NET_RECV` adds the sender after the state (`ok <n> open <address>:<port>`), and `CALL_NET_SEND`
/// answers the sender of the last datagram received (`Inval` before any). Ports below 1024 are the admin's
/// (`Acces`); `Exist` if the port is taken (by another listener or the HTTP server).
pub const CALL_NET_OPEN: u8 = 0xFB;
/// `CALL_NET_SEND` id, then the raw bytes (the rest of the request after the zero byte that ends `id`, at most
/// `NET_CHUNK_MAX`): answers `ok <n>`, the bytes taken now (0 while a TCP connection is still opening or its
/// send buffer is full: try again). A UDP send is one datagram.
pub const CALL_NET_SEND: u8 = 0xFC;
/// `CALL_NET_RECV` id, max: answers `ok <n> <state>`, a newline, then `n` raw bytes (at most `max` and
/// `NET_CHUNK_MAX`, and what the answer buffer holds beside the session header and `NET_RECV_ROOM`; a buffer smaller
/// than those is `TooBig`; for UDP one datagram, or nothing). `state` is `opening`, `open`, `eof` (the peer finished
/// sending; what it sent has been read) or `closed` (refused, reset or timed out); for listeners see
/// `CALL_NET_OPEN`.
pub const CALL_NET_RECV: u8 = 0xFD;
/// `CALL_NET_CLOSE` id: closes the connection (TCP sends FIN). Answers `ok`. Connections a process left open
/// are closed when it ends. Only the process that opened a connection can use or close it (`BadF` otherwise).
pub const CALL_NET_CLOSE: u8 = 0xFE;
/// `CALL_NET_WAIT` ms, want, id... (ABI 1.24): waits until one of the connections (at most `NET_OPEN_MAX`) is
/// ready, or `ms` (at most `NET_WAIT_MAX_MS`) pass. `want` is `r` (readable: a receive would report data, a
/// datagram, a taken connection, the end or a failure), `w` (writable: a send would take bytes) or `rw`.
/// Answers `ok <n>` and then, for each ready connection, ` <id>:<r|w|rw|x>`; `x` means the id is not open
/// (closed, never opened, or another process's). `n` 0 means the time passed. The program sleeps in the call
/// meanwhile; the kernel looks again at least every 10 ms. Errors: `Inval` (bad time, want or id list),
/// `Perm` (the filter lacks `ALLOW_NET`), `Pipe` (no network).
/// (0xFF is the empty probe every program may send to read its session header, so this call sits below the range.)
pub const CALL_NET_WAIT: u8 = 0xEF;
/// `CALL_NET_SET` id, option, value (ABI 1.28): sets something about a TCP connection the process opened or took.
/// Answers `ok`. Options:
/// - `finish` (no value): nothing more will be sent. What was sent before still goes out, then the far end sees the
///   end; receiving goes on until it finishes too. A send after this is refused (`Pipe`).
/// - `nodelay` 1: small sends go out at once instead of waiting for the answer to the one before (0, the start: they
///   wait).
/// - `keepalive` seconds (at most 7200; 0, the start: off): asks the far end after so long without a word from it.
///   With no answer for `timeout`, the connection is `closed`.
/// - `timeout` seconds (1 to 3600; 10 at the start): how long the far end may leave something unanswered before the
///   connection is `closed`.
///
/// Errors: `Inval` (another option or value, or not a TCP connection), `BadF`, `Perm`, `Pipe`.
pub const CALL_NET_SET: u8 = 0xEE;
pub const NET_KEEPALIVE_MAX_S: u64 = 7200;
pub const NET_TIMEOUT_MAX_S: u64 = 3600;
pub const NET_WAIT_MAX_MS: u32 = 60_000;
pub const NET_OPEN_MAX: usize = 8;
pub const NET_SOCKS_MAX: usize = 32;
pub const NET_CHUNK_MAX: usize = 16 * 1024;
/// Room a receive keeps in the answer buffer for its answer line or a taken connection's far end.
pub const NET_RECV_ROOM: usize = 128;
pub const FILE_OPEN_MAX: usize = 8;
pub const FILE_BYTES_MAX: usize = 32 << 20;
pub const FILE_CHUNK_MAX: usize = 48 * 1024;
pub const FSW_CREATE: u8 = 1;
pub const FSW_MODIFY: u8 = 2;
pub const FSW_REMOVE: u8 = 3;
pub const FSW_MOVED_FROM: u8 = 4;
pub const FSW_MOVED_TO: u8 = 5;
pub const FSW_ATTRIB: u8 = 6;
pub const FSW_OVERFLOW: u8 = 0x80;

/// The clock page (ABI 1.7): one read-only page the kernel maps into every process and updates on each timer
/// tick, so reading the clock needs no system call. Read it as a sequence lock: read `SEQ`, the fields, then
/// `SEQ` again; use the fields only if both reads are equal and even.
pub mod timepage {
    pub const MAGIC: u32 = 0x454D_4954; // "TIME"
    /// A higher version only adds fields. 2 (ABI 1.32) added the time zone.
    pub const VERSION: u32 = 2;
    /// Byte offsets: magic (u32), version (u32), sequence (u64), monotonic milliseconds (u64), Unix seconds
    /// (u64), milliseconds per tick (u64), minutes the machine's time zone is ahead of UTC (i64).
    pub const OFF_MAGIC: usize = 0;
    pub const OFF_VERSION: usize = 4;
    pub const OFF_SEQ: usize = 8;
    pub const OFF_MS: usize = 16;
    pub const OFF_UNIX: usize = 24;
    pub const OFF_TICK_MS: usize = 32;
    pub const OFF_ZONE: usize = 40;
    /// The time zone while configd, its authority, has not told the kernel yet.
    pub const ZONE_UNKNOWN: i64 = i64::MIN;
}

/// The minor ABI version that added a call (major 1 throughout), or None if there is no such call. Numbers are
/// never reused: a call that goes away keeps its number and answers `NoSys`.
pub const fn since(nr: u64) -> Option<u32> {
    Some(match nr {
        SYS_UP | SYS_SAY | SYS_END | SYS_PID | SYS_YIELD | SYS_SLEEP | SYS_READ | SYS_CALL | SYS_CPU | SYS_CONSOLE_ABI => 0,
        SYS_DEV | SYS_CFG | SYS_MAP | SYS_DMA | SYS_PHYS | SYS_SCREEN | SYS_PROBE_READ | SYS_VCS_PROBE | SYS_NIC | SYS_BLK | SYS_SND | SYS_USB | SYS_PIO => 0,
        SYS_GETID | SYS_CLOCK | SYS_MEM_GROW | SYS_MEM_INFO | SYS_MSG_SEND | SYS_MSG_RECV => 1,
        SYS_GETRANDOM | SYS_KILL | SYS_MEM_SHRINK => 2,
        SYS_SPAWN | SYS_WAIT | SYS_THREAD | SYS_FUTEX | SYS_SETPRIO | SYS_AFFINITY | SYS_RLIMIT_CPU | SYS_SET_TLS => 3,
        SYS_MMAP | SYS_MUNMAP | SYS_MPROTECT | SYS_SHM_OPEN | SYS_SHM_UNLINK | SYS_MEM_STAT | SYS_PAGEOUT => 4,
        SYS_SVC_REPORT | SYS_SIGACTION | SYS_SIGRETURN | SYS_SETPGID | SYS_SETSID | SYS_NICE | SYS_MSYNC => 5,
        SYS_CHAN_CREATE | SYS_CHAN_WRITE | SYS_CHAN_READ | SYS_CHAN_WAIT | SYS_HANDLE_CLOSE => 6,
        SYS_PIPE_CREATE | SYS_SOCK_LISTEN | SYS_SOCK_CONNECT | SYS_SOCK_ACCEPT | SYS_RESTRICT | SYS_ABI_QUERY | SYS_CALL_ASYNC => 7,
        SYS_UNVEIL => 8,
        SYS_SETUID => 9,
        SYS_POWER => 10,
        SYS_SIGMASK | SYS_ARGS | SYS_EXEC | SYS_CPU_SHARES | SYS_OVERCOMMIT => 13,
        SYS_TRACE => 14,
        SYS_LIMIT => 19,
        SYS_DRV_PM => 20,
        SYS_CALL_CANCEL => 26,
        SYS_SOUND => 38,
        SYS_HELPER => 40,
        SYS_GPU_KICK => 46,
        _ => return None,
    })
}

/// The group of calls a system call needs (0: always allowed). `a3` and `a4` are its third and fourth arguments,
/// for the flags that make `mmap` and `spawn` reach files.
pub const fn needs(nr: u64, a3: u64, a4: u64) -> u32 {
    match nr {
        SYS_UP | SYS_END | SYS_PID | SYS_YIELD | SYS_SLEEP | SYS_CPU | SYS_CONSOLE_ABI | SYS_GETID | SYS_CLOCK | SYS_MEM_INFO | SYS_MEM_STAT
        | SYS_GETRANDOM | SYS_SIGRETURN | SYS_WAIT | SYS_FUTEX | SYS_RLIMIT_CPU | SYS_RESTRICT | SYS_ABI_QUERY | SYS_UNVEIL | SYS_SETUID | SYS_ARGS | SYS_LIMIT => 0,
        SYS_SAY | SYS_READ => ALLOW_CONSOLE,
        SYS_MMAP if a4 & MAP_FILE != 0 => ALLOW_FILES,
        SYS_MEM_GROW | SYS_MEM_SHRINK | SYS_SET_TLS | SYS_MMAP | SYS_MUNMAP | SYS_MPROTECT | SYS_SHM_OPEN | SYS_SHM_UNLINK | SYS_PAGEOUT | SYS_OVERCOMMIT => ALLOW_MEMORY,
        SYS_CALL | SYS_CALL_ASYNC | SYS_CALL_CANCEL | SYS_MSYNC => ALLOW_FILES,
        SYS_SPAWN | SYS_EXEC if a3 & SPAWN_PATH != 0 => ALLOW_PROC | ALLOW_FILES,
        SYS_SPAWN | SYS_EXEC | SYS_THREAD => ALLOW_PROC,
        SYS_KILL | SYS_SIGACTION | SYS_SIGMASK | SYS_SETPGID | SYS_SETSID | SYS_NICE | SYS_SETPRIO | SYS_AFFINITY | SYS_CPU_SHARES | SYS_TRACE => ALLOW_SIGNAL,
        SYS_MSG_SEND | SYS_MSG_RECV | SYS_CHAN_CREATE | SYS_CHAN_WRITE | SYS_CHAN_READ | SYS_CHAN_WAIT | SYS_HANDLE_CLOSE | SYS_PIPE_CREATE | SYS_POWER | SYS_SOUND | SYS_HELPER | SYS_GPU_KICK => ALLOW_IPC,
        SYS_SOCK_LISTEN | SYS_SOCK_CONNECT | SYS_SOCK_ACCEPT => ALLOW_SOCKET,
        SYS_SVC_REPORT => ALLOW_SERVICE,
        SYS_DEV | SYS_CFG | SYS_MAP | SYS_DMA | SYS_PHYS | SYS_SCREEN | SYS_PROBE_READ | SYS_VCS_PROBE | SYS_NIC | SYS_BLK | SYS_SND | SYS_USB | SYS_PIO | SYS_DRV_PM => ALLOW_DRIVER,
        // Unknown numbers fail on their own; the filter does not change that.
        _ => 0,
    }
}

/// Signal numbers (the POSIX values). Others are refused with `Inval`.
pub const SIGHUP: u64 = 1;
pub const SIGINT: u64 = 2;
pub const SIGKILL: u64 = 9;
pub const SIGUSR1: u64 = 10;
pub const SIGUSR2: u64 = 12;
pub const SIGTERM: u64 = 15;
pub const SIGCHLD: u64 = 17;
/// Continues a stopped process (always, even when blocked or ignored), then runs its handler if it has one
/// (ABI 1.13).
pub const SIGCONT: u64 = 18;
/// Stops every thread of a process until SIGCONT or KILL; it cannot be handled, ignored or blocked (ABI 1.13).
pub const SIGSTOP: u64 = 19;
/// Stop request: stops by default, may be handled, ignored or blocked (ABI 1.13).
pub const SIGTSTP: u64 = 20;
/// Signals the kernel knows, as a bit mask (bit n = signal n).
pub const SIG_KNOWN: u32 = (1 << 1) | (1 << 2) | (1 << 9) | (1 << 10) | (1 << 12) | (1 << 15) | (1 << 17) | (1 << 18) | (1 << 19) | (1 << 20);
/// `sigaction` handler values: the default action, or ignore.
pub const SIG_DFL: u64 = 0;
pub const SIG_IGN: u64 = 1;
/// `kill` flag in the signal argument: the pid is a process group id.
pub const KILL_GROUP: u64 = 0x100;
/// Bytes the kernel pushes for a signal frame (FPU area and registers).
pub const SIGFRAME_BYTES: u64 = 672;
/// Protection bits for `mmap` and `mprotect`. There is no execute bit: programs run only from signed images.
pub const PROT_READ: u64 = 1;
pub const PROT_WRITE: u64 = 2;
/// `mprotect` only (ABI 1.5): executable and read-only; never together with `PROT_WRITE`. Not for apps.
pub const PROT_EXEC: u64 = 4;
/// `mmap` flags: object kind (anonymous is the default), copy-on-write, eager allocation.
pub const MAP_SHM: u64 = 1;
pub const MAP_FILE: u64 = 2;
pub const MAP_PRIVATE: u64 = 4;
pub const MAP_POPULATE: u64 = 8;
/// Anonymous memory in 2 MiB pages: length a multiple of 2 MiB, allocated at once, address 2 MiB aligned.
pub const MAP_HUGE: u64 = 16;
/// `mmap` flag (ABI 1.5): map at the address given as the first argument, which must be free (with its guard pages); never replaces a mapping.
pub const MAP_FIXED: u64 = 32;
/// `mmap` flag (ABI 1.5), with `MAP_FILE` and `PROT_WRITE`: `msync` writes the mapping back to the file.
pub const MAP_WRITEBACK: u64 = 64;
/// `mmap` flag (ABI 1.5), with `MAP_FILE`: the pages are the file's page-cache entry, shared by every process that
/// maps it; `read` and `put` go through it while it is mapped. Writable needs write access; written back on last unmap.
pub const MAP_SHARED: u64 = 128;
/// Pages in one huge page, and the swap limits: compressed bytes held for all processes.
pub const HUGE_PAGES: u64 = 512;
pub const SWAP_MAX_BYTES: u64 = 16 * 1024 * 1024;
/// `shm_open` flags.
pub const SHM_CREATE: u64 = 1;
pub const SHM_EXCL: u64 = 2;
/// `mem_stat` selectors.
pub const STAT_USED: u64 = 0;
pub const STAT_BUDGET: u64 = 1;
pub const STAT_MAPPED: u64 = 2;
pub const STAT_REGIONS: u64 = 3;
pub const STAT_OOM_KILLS: u64 = 4;
pub const STAT_FAULTS: u64 = 5;
pub const STAT_SHM_PAGES: u64 = 6;
pub const STAT_HEAP_FREE: u64 = 7;
pub const STAT_SWAPPED: u64 = 8;
pub const STAT_SWAP_BYTES: u64 = 9;
pub const STAT_SWAP_INS: u64 = 10;
pub const STAT_HUGE: u64 = 11;
pub const STAT_RECLAIMED: u64 = 12;
pub const STAT_DISK_PAGES: u64 = 13;
pub const STAT_DISK_READS: u64 = 14;
pub const STAT_DISK_WRITES: u64 = 15;
pub const STAT_SHOOTDOWNS: u64 = 16;
/// Scheduler counters (ABI 1.5): passes of the scheduler, full scans for expired timers, reschedule interrupts sent to idle CPUs.
pub const STAT_SCHED_PASSES: u64 = 17;
pub const STAT_TIMER_SCANS: u64 = 18;
pub const STAT_RESCHEDS: u64 = 19;
/// Pages promised to all processes (mapped, touched or not, plus grown heaps) and the system-wide limit (ABI 1.5).
pub const STAT_COMMITTED: u64 = 20;
pub const STAT_COMMIT_LIMIT: u64 = 21;
/// Pages taken from programs running on other CPUs because a request could not wait for the background step.
pub const STAT_SYNC_RECLAIMED: u64 = 22;
/// Block cache (ABI 1.7): hits, misses, blocks read ahead, read-ahead blocks used, blocks held, device read requests.
pub const STAT_BC_HITS: u64 = 23;
pub const STAT_BC_MISSES: u64 = 24;
pub const STAT_BC_AHEAD: u64 = 25;
pub const STAT_BC_AHEAD_USED: u64 = 26;
pub const STAT_BC_BLOCKS: u64 = 27;
pub const STAT_BC_DEV_READS: u64 = 28;
/// IO scheduler (ABI 1.7): service requests served, requests left for the next pass when a pass used its time
/// budget, asynchronous answers delivered.
pub const STAT_IO_SERVED: u64 = 29;
pub const STAT_IO_DEFERRED: u64 = 30;
pub const STAT_AIO_DONE: u64 = 31;
/// Servers' wake-to-run latency (ABI 1.9): wake-ups measured, average and worst in microseconds; reschedule
/// interrupts that preempted a busy CPU for a woken server; kernel doorbell rings.
pub const STAT_WAKES: u64 = 32;
pub const STAT_WAKE_AVG_US: u64 = 33;
pub const STAT_WAKE_MAX_US: u64 = 34;
pub const STAT_PREEMPTS: u64 = 35;
pub const STAT_BELLS: u64 = 36;
/// What the file systems wrote to all disks (ABI 1.34): requests, the 4 KiB blocks in them, and flushes.
pub const STAT_DEV_WRITES: u64 = 37;
pub const STAT_DEV_WRITTEN: u64 = 38;
pub const STAT_DEV_FLUSHES: u64 = 39;
/// Pages the caller may map in all (ABI 1.41; before, `MMAP_MAX_PAGES` for every program).
pub const STAT_MAP_LIMIT: u64 = 40;
/// `overcommit(mode, ratio)` (ABI 1.13): the policy for pages promised to all processes. `OVERCOMMIT_HEURISTIC`
/// (the default) allows the user budget times `ratio` percent plus the swap space; `OVERCOMMIT_STRICT` allows the
/// budget plus the swap space, so every promised page can be backed; `OVERCOMMIT_ALWAYS` sets no system-wide limit
/// (per-process limits still apply). `mode` `OVERCOMMIT_QUERY` changes nothing; changing it needs the admin.
/// Returns the previous mode in the low 8 bits and the previous ratio above them.
pub const SYS_OVERCOMMIT: u64 = 0xb2;
/// `trace(op, pid, buf, cap)` (ABI 1.14): system-call tracing. The traced process is one of the caller's own
/// (admin: any user process); initd, drivers and system servers cannot be traced, and neither can the caller's
/// own process. `TRACE_START` starts recording every call its threads make into a kernel ring of `TRACE_RING`
/// records (the oldest go when it is full, and are counted); `TRACE_STOP` ends it; `TRACE_READ` moves recorded
/// calls into `buf` (`cap` bytes) as `TRACE_RECORD`-byte records (see [`TraceRecord`]) and returns how many.
/// Once the process has ended and its last record was read, `TRACE_READ` fails with `Srch`. A trace ends with
/// its tracer. At most `TRACE_MAX` traces run at once (`Again` beyond that).
pub const SYS_TRACE: u64 = 0xb3;
pub const TRACE_START: u64 = 1;
pub const TRACE_STOP: u64 = 2;
pub const TRACE_READ: u64 = 3;
pub const TRACE_RING: usize = 256;
pub const TRACE_MAX: usize = 4;
/// `limit(pid, kind, value)` (ABI 1.19): lowers a resource limit of the caller (`pid` 0) or of one of its own
/// child processes (a supervisor sets them, typically on a child started with `SPAWN_STOPPED`). A limit can only
/// be lowered: a higher value than the current one is `Perm`. `LIMIT_CPU`: CPU seconds from now (1 to 86400),
/// after which the process ends with `EXIT_CPU_LIMIT`; `LIMIT_MEMORY`: pages of heap and mappings together (at
/// least `LIMIT_MEMORY_MIN`), beyond which growing fails with `NoMem`; `LIMIT_CALLS`: the system-call groups
/// (`ALLOW_*`) the process keeps, as `restrict` would set them. Returns the limit now in force.
pub const SYS_LIMIT: u64 = 0xb4;
pub const LIMIT_CPU: u64 = 1;
pub const LIMIT_MEMORY: u64 = 2;
pub const LIMIT_CALLS: u64 = 3;
pub const LIMIT_MEMORY_MIN: u64 = 64;
pub const TRACE_RECORD: usize = 48;
/// `TraceRecord::ret` of a call that blocked or ended the thread: its result came later and is not recorded.
pub const TRACE_BLOCKED: u64 = u64::MAX;
/// `TraceRecord::nr` of a record that stands for records lost to a full ring; `a0` holds how many.
pub const TRACE_LOST: u32 = 0;

/// One traced call: the thread, the call number, its first three arguments, the result, and the uptime in ms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TraceRecord { pub tid: u32, pub nr: u32, pub a0: u64, pub a1: u64, pub a2: u64, pub ret: u64, pub ms: u64 }
impl TraceRecord {
    pub fn to_bytes(&self) -> [u8; TRACE_RECORD] {
        let mut b = [0u8; TRACE_RECORD];
        b[0..4].copy_from_slice(&self.tid.to_le_bytes());
        b[4..8].copy_from_slice(&self.nr.to_le_bytes());
        for (i, v) in [self.a0, self.a1, self.a2, self.ret, self.ms].iter().enumerate() { b[8 + i * 8..16 + i * 8].copy_from_slice(&v.to_le_bytes()); }
        b
    }
    pub fn from_bytes(b: &[u8]) -> Option<TraceRecord> {
        if b.len() < TRACE_RECORD { return None; }
        let u = |o: usize| u64::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7]]);
        Some(TraceRecord { tid: u32::from_le_bytes([b[0], b[1], b[2], b[3]]), nr: u32::from_le_bytes([b[4], b[5], b[6], b[7]]), a0: u(8), a1: u(16), a2: u(24), ret: u(32), ms: u(40) })
    }
}

/// The name of a call number, from [`TABLE`].
pub fn call_name(nr: u64) -> Option<&'static str> { TABLE.iter().find(|c| c.nr == nr).map(|c| c.name) }

pub const OVERCOMMIT_HEURISTIC: u64 = 0;
pub const OVERCOMMIT_STRICT: u64 = 1;
pub const OVERCOMMIT_ALWAYS: u64 = 2;
pub const OVERCOMMIT_QUERY: u64 = 255;
pub const OVERCOMMIT_RATIO_DEFAULT: u64 = 300;
pub const OVERCOMMIT_RATIO_MAX: u64 = 1000;
/// `pageout` flag: also move pages that do not compress (they wait uncompressed for the disk).
pub const PAGEOUT_FORCE: u64 = 1;
/// Limits: pages every program may map with `mmap` at least, regions of one process (24 before ABI 1.41) and mapped files among
/// them, pages in one shared object, objects in
/// the system. Since ABI 1.41 a program may map a third of what all programs may have together, which goes by the machine's
/// memory (`mem_stat` `STAT_MAP_LIMIT` and `STAT_BUDGET`); huge pages (`MAP_HUGE`) are no more than this many still.
pub const MMAP_MAX_PAGES: u64 = 4096;
pub const MMAP_MAX_REGIONS: usize = 256;
pub const MMAP_MAX_FILES: usize = 24;
pub const SHM_MAX_PAGES: u64 = 64;
pub const SHM_MAX_OBJECTS: usize = 16;
pub const SHM_NAME_MAX: u64 = 23;
/// Largest file `mmap` will map, in pages (4 MiB; 64 before ABI 1.13). A private mapping whose pages are read as they
/// are touched has no such limit since ABI 1.32: files of 256 KiB or more on an AuraFS volume, without
/// `MAP_WRITEBACK` or `MAP_POPULATE`. The first `len` bytes are mapped, within what the program may map.
pub const MAP_FILE_MAX_PAGES: u64 = 1024;
/// What people's programs may always have together, in pages (48 MiB). How many it is on this machine: `STAT_BUDGET` (since ABI
/// 1.41; before, this for every machine). Past it the kernel swaps pages out, and then ends the biggest ordinary-user process.
pub const USER_BUDGET_PAGES: u64 = 12288;
/// Exit code of a process ended by the out-of-memory policy.
pub const EXIT_OOM: i64 = -23;
/// `wait` flag: return `Again` at once instead of blocking.
pub const WNOHANG: u64 = 1;
/// `wait` flag (ABI 1.5): from now on the kernel sends the caller a message from pid 0, `exit <pid>`, when one of its children ends. Returns 0 at once.
pub const WNOTIFY: u64 = 2;
/// `wait` flags (ABI 1.13): also report a child that stopped (`WUNTRACED`) or was continued (`WCONTINUED`) since
/// the last report. Such a report returns the pid with `WAIT_STOPPED` or `WAIT_CONTINUED` added, and the signal
/// (STOP, TSTP or CONT) as the status; the child stays a child. The parent also gets CHLD for each change.
pub const WUNTRACED: u64 = 4;
pub const WCONTINUED: u64 = 8;
pub const WAIT_STOPPED: u64 = 1 << 32;
pub const WAIT_CONTINUED: u64 = 2 << 32;
/// `futex` operations.
pub const FUTEX_WAIT: u64 = 0;
pub const FUTEX_WAKE: u64 = 1;
/// Priority-inheritance locks (ABI 1.13). The word holds the owner's thread id (0 when free) and
/// `FUTEX_WAITERS` while others wait. Take it in user mode with compare-and-swap 0 -> tid and call
/// `FUTEX_LOCK_PI` only when that fails; while blocked, the owner runs at least at the waiter's class.
/// Returns 0 once the caller owns the word, 1 when the owner ended without unlocking (try again), `Again`
/// when the timeout (0 = try once) passed. Release with compare-and-swap tid -> 0 and call
/// `FUTEX_UNLOCK_PI` when that fails; the kernel hands the word to the waiter of the highest class.
pub const FUTEX_LOCK_PI: u64 = 2;
pub const FUTEX_UNLOCK_PI: u64 = 3;
pub const FUTEX_WAITERS: u32 = 0x8000_0000;
pub const FUTEX_TID_MASK: u32 = 0x3fff_ffff;
/// Limits: children and extra threads per process, and priority classes.
pub const MAX_CHILDREN: usize = 8;
/// Children the service manager (pid 1) may have at once: one per supervised service.
pub const INIT_MAX_CHILDREN: usize = 24;
pub const MAX_THREADS: usize = 8;
pub const PRIO_LOW: u64 = 0;
pub const PRIO_NORMAL: u64 = 1;
pub const PRIO_HIGH: u64 = 2;
/// Real-time class (ABI 1.5, admin only): runs before every other class, up to `RT_SHARE` percent of each CPU over any stretch of time.
pub const PRIO_REALTIME: u64 = 3;
pub const RT_SHARE: u64 = 95;
/// Nice range; a higher value means a smaller share of the CPU within a class.
pub const NICE_MIN: i64 = -20;
pub const NICE_MAX: i64 = 19;
/// Exit code of a process stopped for using its CPU limit.
pub const EXIT_CPU_LIMIT: i64 = -24;
/// Exit code of a process stopped by a failed control-flow integrity check (an indirect call whose target
/// has the wrong type).
pub const EXIT_CFI: i64 = -25;
/// Exit code of a program that found its stack canary overwritten (written by the program's runtime).
pub const EXIT_STACK_SMASH: i64 = -26;
/// Waits that never time out.
pub const WAIT_FOREVER: u64 = u64::MAX;
/// `msg_recv` timeout meaning wait without limit.
pub const MSG_FOREVER: u64 = u64::MAX;
/// Largest `getrandom` request.
pub const RANDOM_MAX: u64 = 256;
// Driver calls (only for a process the kernel started as a device driver).
pub const SYS_DEV: u64 = 0x80;
pub const SYS_CFG: u64 = 0x81;
pub const SYS_MAP: u64 = 0x82;
pub const SYS_DMA: u64 = 0x83;
pub const SYS_PHYS: u64 = 0x84;
pub const SYS_SCREEN: u64 = 0x85;
pub const SYS_PROBE_READ: u64 = 0x86;
pub const SYS_VCS_PROBE: u64 = 0x87;
/// nic(op, address): network drivers only. Op 0 registers the driver's DMA mailbox (see `nic`).
pub const SYS_NIC: u64 = 0x88;
/// blk(op, address): storage drivers only. Op 0 registers the driver's DMA mailbox (see `blk`).
pub const SYS_BLK: u64 = 0x89;
/// snd(op, address): sound drivers only. Op 0 registers the driver's DMA mailbox (see `snd`).
pub const SYS_SND: u64 = 0x8a;
/// usb(op, address): driver mailboxes that are not storage, network or sound. Op 0, from a USB host controller
/// driver, registers its input and device-list mailbox (see `usb`); its mass storage goes through a `blk`
/// mailbox registered as well. Op 1 (`chr::REGISTER`), from a legacy character-device driver, registers its
/// `chr` mailbox. Op 2 (`sensor::REGISTER`, ABI 1.25), from a platform-management driver (IPMI), registers its
/// `sensor` mailbox.
pub const SYS_USB: u64 = 0x8b;
/// pio(port, op, value): drivers only, for the I/O-port BARs of their own device. `op` is the access width in
/// bytes (1, 2 or 4), plus `PIO_WRITE` to write `value`; a read returns the value, a write 0, and a port the
/// grant does not cover `u64::MAX`.
pub const SYS_PIO: u64 = 0x8c;
pub const PIO_WRITE: u64 = 0x10;
/// drv_pm(op, seq, ok) (ABI 1.20): drivers only, the power contract. Drivers take no messages, so it all goes
/// through this call. `DRV_PM_TAKE` says the driver answers suspend and resume requests. `DRV_PM_POLL` returns
/// the request waiting for it, `(step << 32) | seq` (`step` is `DRV_PM_SUSPEND` or `DRV_PM_RESUME`), or 0 for
/// none; the kernel wakes the driver from `sleep` when it posts one, so a driver checks once per pass of its main
/// loop. `DRV_PM_ANSWER` answers request `seq` with `ok` 1 (done) or 0 (the device did not make it). A suspend
/// means: finish the request in hand, start no new DMA, leave the device alone until the resume. A resume means:
/// set the device up again from scratch (it may have lost power) and go back to work. A driver that does not
/// answer within the deadline (`aurora_drvpack::sleep`) is stopped and started again. `Inval` for a stale `seq`.
pub const SYS_DRV_PM: u64 = 0x8d;
pub const DRV_PM_TAKE: u64 = 0;
pub const DRV_PM_ANSWER: u64 = 1;
pub const DRV_PM_POLL: u64 = 2;
pub const DRV_PM_SUSPEND: u64 = 1;
pub const DRV_PM_RESUME: u64 = 2;

/// Layout of the mailbox shared between the kernel's TCP/IP stack and a user-mode
/// network driver. It lives in the driver's DMA memory; the kernel treats every
/// field the driver writes as untrusted and clamps it.
pub mod nic {
    pub const MAGIC: u32 = 0x3143_494E; // "NIC1"
    pub const SLOTS: u32 = 32;
    pub const SLOT_BYTES: usize = 2048;
    pub const HEADER_BYTES: usize = 4096;
    pub const MAX_FRAME: usize = 1518;
    pub const TX_AT: usize = HEADER_BYTES;
    pub const RX_AT: usize = HEADER_BYTES + SLOTS as usize * SLOT_BYTES;
    pub const BYTES: usize = RX_AT + SLOTS as usize * SLOT_BYTES;
    pub const PAGES: usize = BYTES / 4096;
    // Header fields (byte offsets). Kernel-written: MAGIC, MAC, EPOCH, TX_PROD, RX_CONS.
    // Driver-written: LINK, SPEED, READY, ACK, TX_CONS, RX_PROD, HEARTBEAT.
    pub const O_MAGIC: usize = 0;
    pub const O_MAC: usize = 8;
    pub const O_LINK: usize = 52;
    pub const O_SPEED: usize = 16;
    pub const O_EPOCH: usize = 20;
    pub const O_ACK: usize = 24;
    pub const O_READY: usize = 28;
    pub const O_TX_PROD: usize = 32;
    pub const O_TX_CONS: usize = 36;
    pub const O_RX_PROD: usize = 40;
    pub const O_RX_CONS: usize = 44;
    pub const O_HEARTBEAT: usize = 48;
}

/// Layout of the byte-stream mailbox of a legacy character device served in ring 3: the parallel printer port
/// (`KIND_LPT`, LPT1 at 0x378) and the second serial port (`KIND_UART`, COM2 at 0x2F8; COM1 stays the kernel's
/// log). The driver registers it with `usb` op `CHR_REGISTER` in its DMA memory. The kernel writes bytes to send
/// into the transmit ring and reads what the device received from the receive ring; every index the driver
/// writes is checked against the ring size, and the kernel never follows anything else the driver wrote.
pub mod chr {
    pub const MAGIC: u32 = 0x3152_4843; // "CHR1"
    pub const REGISTER: u64 = 1;
    pub const HEADER_BYTES: usize = 4096;
    pub const TX_AT: usize = HEADER_BYTES;
    pub const TX_BYTES: usize = 8192;
    pub const RX_AT: usize = TX_AT + TX_BYTES;
    pub const RX_BYTES: usize = 4096;
    pub const BYTES: usize = RX_AT + RX_BYTES;
    pub const PAGES: usize = BYTES / 4096;
    // Kernel-written: MAGIC, EPOCH, TX_PROD, RX_CONS, MODE. Driver-written: READY, KIND, STATUS, TX_CONS,
    // RX_PROD, ERRORS, ACK.
    pub const O_MAGIC: usize = 0;
    pub const O_READY: usize = 4;
    pub const O_KIND: usize = 8;
    pub const O_STATUS: usize = 12;
    pub const O_TX_PROD: usize = 16;
    pub const O_TX_CONS: usize = 20;
    pub const O_RX_PROD: usize = 24;
    pub const O_RX_CONS: usize = 28;
    pub const O_EPOCH: usize = 32;
    pub const O_ACK: usize = 36;
    pub const O_ERRORS: usize = 40;
    /// Kernel-written mode: for a serial port, `MODE_LOOPBACK` turns the chip's internal loopback on (self-test).
    pub const O_MODE: usize = 44;
    pub const MODE_LOOPBACK: u32 = 1;
    pub const KIND_LPT: u32 = 1;
    pub const KIND_UART: u32 = 2;
    /// Parallel port status, as the driver reports it (the port's status register, bits 3 to 7).
    pub const LPT_ERROR_N: u32 = 1 << 3;
    pub const LPT_SELECT: u32 = 1 << 4;
    pub const LPT_PAPER_OUT: u32 = 1 << 5;
    pub const LPT_ACK_N: u32 = 1 << 6;
    pub const LPT_BUSY_N: u32 = 1 << 7;
}

/// Layout of the sensor mailbox a platform-management driver (IPMI system interface to the BMC) shares with
/// the kernel, registered with `usb` op `REGISTER` (ABI 1.25). One page in the driver's DMA memory. The driver
/// keeps a table of the server's field-replaceable parts it can see (power supplies, fans) with their state,
/// and raises `O_CHANGES` when anything in it changes; the kernel compares the table with what it knew and
/// tells devd. Every field is untrusted: kinds and states outside the lists below are ignored, names filtered.
pub mod sensor {
    pub const MAGIC: u32 = 0x3153_4E53; // "SNS1"
    pub const REGISTER: u64 = 2;
    pub const BYTES: usize = 4096;
    pub const PAGES: usize = 1;
    // Kernel-written: MAGIC. Driver-written: READY, COUNT, CHANGES and the table.
    pub const O_MAGIC: usize = 0;
    pub const O_READY: usize = 4;
    pub const O_COUNT: usize = 8;
    pub const O_CHANGES: usize = 12;
    pub const TABLE_AT: usize = 64;
    pub const ENTRY_BYTES: usize = 64;
    pub const MAX: usize = 48;
    // One entry: kind (u8), state (u8), sensor number (u8), value (u32 at 4: RPM for a fan, watts for a power
    // supply, 0 if not read), name (NUL-padded, at 16).
    pub const E_KIND: usize = 0;
    pub const E_STATE: usize = 1;
    pub const E_NUMBER: usize = 2;
    pub const E_VALUE: usize = 4;
    pub const E_NAME: usize = 16;
    pub const NAME_BYTES: usize = 32;
    pub const KIND_PSU: u8 = 1;
    pub const KIND_FAN: u8 = 2;
    /// Not there (pulled out of its bay, or its sensor reports it absent).
    pub const ST_ABSENT: u8 = 0;
    /// Present and working.
    pub const ST_OK: u8 = 1;
    /// Present but failed (a power supply's failure bit, a fan that stopped).
    pub const ST_FAILED: u8 = 2;
    /// A power supply present but without input power (its cord pulled or its feed down).
    pub const ST_NO_INPUT: u8 = 3;
}

/// Layout of the mailbox shared between the kernel's file systems and a user-mode
/// storage driver (one per controller; it serves every disk on it). It lives in the
/// driver's DMA memory. The kernel posts one request at a time and treats every field
/// the driver writes as untrusted: numbers are clamped, text is filtered, and a driver
/// that stops answering fails the request instead of stalling the kernel.
///
/// All sizes and addresses in requests are in 4 KiB blocks.
pub mod blk {
    pub const MAGIC: u32 = 0x314B_4C42; // "BLK1"
    pub const HEADER_BYTES: usize = 4096;
    /// Data of one request: the device moves it directly to or from here.
    pub const DATA_AT: usize = HEADER_BYTES;
    pub const DATA_BLOCKS: usize = 32;
    pub const DATA_BYTES: usize = DATA_BLOCKS * 4096;
    pub const BYTES: usize = DATA_AT + DATA_BYTES;
    pub const PAGES: usize = BYTES / 4096;
    pub const MAX_DISKS: usize = 8;
    // Header fields (byte offsets). Kernel-written: MAGIC, EPOCH, SEQ, OP, DISK, LBA, COUNT.
    // Driver-written: READY, ACK, DISKS, HEARTBEAT, DONE, STATUS, RESULT and the disk table.
    pub const O_MAGIC: usize = 0;
    pub const O_READY: usize = 4;
    pub const O_EPOCH: usize = 8;
    pub const O_ACK: usize = 12;
    pub const O_DISKS: usize = 16;
    pub const O_HEARTBEAT: usize = 20;
    /// Driver-written: raised whenever the disk table changes (a USB stick arrived or left). An entry with
    /// zero blocks is empty.
    pub const O_CHANGES: usize = 24;
    pub const O_SEQ: usize = 32;
    pub const O_DONE: usize = 36;
    pub const O_OP: usize = 40;
    pub const O_DISK: usize = 44;
    pub const O_LBA: usize = 48;
    pub const O_COUNT: usize = 56;
    pub const O_STATUS: usize = 64;
    pub const O_RESULT: usize = 68;
    /// Disk table: `MAX_DISKS` entries of `DISK_BYTES`.
    pub const DISK_AT: usize = 256;
    pub const DISK_BYTES: usize = 128;
    pub const D_BLOCKS: usize = 0;   // u64: capacity in 4 KiB blocks
    pub const D_FLAGS: usize = 8;    // u32: FLAG_*
    pub const D_PORT: usize = 12;    // u32: controller port
    pub const D_MODEL: usize = 16;   // 40 bytes of ASCII
    pub const D_SERIAL: usize = 56;  // 20 bytes of ASCII
    pub const D_MAX_BLOCKS: usize = 76; // u32: most blocks one read or write may move (0: DATA_BLOCKS)
    pub const D_SECTOR: usize = 80;  // u32: the disk's own sector (LBA) size in bytes
    pub const D_FIRMWARE: usize = 84; // 8 bytes of ASCII
    pub const FLAG_TRIM: u32 = 1;
    pub const FLAG_SMART: u32 = 2;
    pub const OP_READ: u32 = 1;
    pub const OP_WRITE: u32 = 2;
    pub const OP_FLUSH: u32 = 3;
    /// Discard `COUNT` blocks at `LBA` (TRIM).
    pub const OP_TRIM: u32 = 4;
    /// Health report: the driver writes text lines (ASCII, newline separated) to the data area and their
    /// length to `RESULT`.
    pub const OP_SMART: u32 = 5;
    pub const ST_OK: u32 = 0;
    pub const ST_IO: u32 = 1;
    pub const ST_UNSUPPORTED: u32 = 2;
    pub const ST_INVALID: u32 = 3;
}

/// Layout of the mailbox shared between the kernel and a user-mode sound (HD Audio) driver. It lives in the
/// driver's DMA memory: a header page, then the cyclic PCM ring the device plays from (48 kHz, 16-bit
/// stereo). The kernel writes sound into the ring and reads the play position the controller itself
/// stores in the header (its DMA position buffer); it posts one command at a time. The kernel reads only
/// fixed offsets and checks every value it uses.
pub mod snd {
    pub const MAGIC: u32 = 0x3144_4E53; // "SND1"
    pub const HEADER_BYTES: usize = 4096;
    /// The controller's DMA position buffer, in a page of its own: 8 bytes per stream, the first 4 the stream's position in the
    /// ring. This page and the ring behind it are lent to `soundd`.
    pub const POSITION_AT: usize = HEADER_BYTES;
    pub const RING_AT: usize = POSITION_AT + 4096;
    pub const RING_PAGES: usize = 128;
    pub const RING_BYTES: usize = RING_PAGES * 4096;
    /// The capture ring (microphone or line in): the controller writes 48 kHz 16-bit stereo here, cyclically.
    pub const CAP_RING_AT: usize = RING_AT + RING_BYTES;
    pub const CAP_RING_PAGES: usize = 32;
    pub const CAP_RING_BYTES: usize = CAP_RING_PAGES * 4096;
    pub const BYTES: usize = CAP_RING_AT + CAP_RING_BYTES;
    pub const PAGES: usize = BYTES / 4096;
    // Kernel-written: MAGIC, EPOCH, SEQ, OP. Driver-written: the rest.
    pub const O_MAGIC: usize = 0;
    pub const O_READY: usize = 4;
    pub const O_EPOCH: usize = 8;
    pub const O_ACK: usize = 12;
    pub const O_HEARTBEAT: usize = 20;
    pub const O_SEQ: usize = 32;
    pub const O_DONE: usize = 36;
    pub const O_OP: usize = 40;
    /// u32, kernel-written: how loud the output is, 0 to 100 percent (100: the amplifier's 0 dB), and `MUTED`. The driver sets
    /// the amplifiers by it whenever it sets the codec up, and when it is told to (`OP_VOLUME`).
    pub const O_VOLUME: usize = 44;
    pub const MUTED: u32 = 1 << 8;
    pub const O_STATUS: usize = 64;
    pub const O_RESULT: usize = 68;
    /// u32: codec vendor and device id (0: no codec answered).
    pub const O_CODEC: usize = 72;
    /// u32: PIN_* of the chosen output (0: no output converter, so no sound).
    pub const O_PIN: usize = 76;
    /// u32: index of the output stream among all the controller's streams (its slot in the position buffer).
    pub const O_STREAM: usize = 80;
    /// u32: length of the setup log text at `LOG_AT`.
    pub const O_LOG_LEN: usize = 84;
    /// u32: CAP_* of the chosen capture input (0: none, so no recording).
    pub const O_CAP_PIN: usize = 88;
    /// u32: index of the capture stream among all the controller's streams (its slot in the position buffer).
    pub const O_CAP_STREAM: usize = 92;
    /// u32: how many steps the volume has (0: this output has no amplifier with any, so its volume cannot be set).
    pub const O_STEPS: usize = 96;
    pub const CAP_NONE: u32 = 0;
    pub const CAP_MIC: u32 = 1;
    pub const CAP_LINE_IN: u32 = 2;
    pub const CAP_INPUT: u32 = 3;
    pub const LOG_AT: usize = 256;
    pub const LOG_BYTES: usize = 1536;
    pub const MAX_STREAMS: usize = 30;
    pub const PIN_NONE: u32 = 0;
    pub const PIN_SPEAKER: u32 = 1;
    pub const PIN_HEADPHONES: u32 = 2;
    pub const PIN_LINE_OUT: u32 = 3;
    pub const PIN_OUTPUT: u32 = 4;
    /// Start the stream (the device plays from the ring).
    pub const OP_START: u32 = 1;
    /// Stop it and rewind to the start of a silent ring.
    pub const OP_STOP: u32 = 3;
    /// Ask the codec for its id (one verb through the CORB and RIRB); the answer goes in `RESULT`.
    pub const OP_CODEC_ID: u32 = 4;
    /// Start capturing into the capture ring from its start (the ring is cleared first).
    pub const OP_CAP_START: u32 = 5;
    /// Stop capturing.
    pub const OP_CAP_STOP: u32 = 6;
    /// Set the volume `O_VOLUME` says.
    pub const OP_VOLUME: u32 = 7;
    pub const ST_OK: u32 = 0;
    pub const ST_IO: u32 = 1;
    pub const ST_INVALID: u32 = 3;
}

/// Layout of the mailbox a user-mode USB host controller driver shares with the kernel (in its DMA memory):
/// HID input reports in a ring the kernel drains, and a text description of the devices on the bus. Mass
/// storage devices are served through a `blk` mailbox of the same driver (the stick's id is its `D_PORT`).
/// The kernel reads fixed offsets only and checks every index.
pub mod usb {
    pub const MAGIC: u32 = 0x3142_5355; // "USB1"
    pub const BYTES: usize = 16384;
    pub const PAGES: usize = BYTES / 4096;
    // Kernel-written: MAGIC, EPOCH, EV_TAIL. Driver-written: the rest.
    pub const O_MAGIC: usize = 0;
    pub const O_READY: usize = 4;
    pub const O_EPOCH: usize = 8;
    pub const O_ACK: usize = 12;
    pub const O_HEARTBEAT: usize = 20;
    /// Reports written so far (the ring slot is the count modulo `EV_SLOTS`).
    pub const O_EV_HEAD: usize = 32;
    /// Reports the kernel has taken.
    pub const O_EV_TAIL: usize = 36;
    /// Devices on the bus, and the length of their description at `DESC_AT`.
    pub const O_DEVICES: usize = 40;
    pub const O_DESC_LEN: usize = 44;
    /// KIND_*: the controller type.
    pub const O_KIND: usize = 48;
    pub const KIND_XHCI: u32 = 1;
    pub const KIND_EHCI: u32 = 2;
    pub const KIND_UHCI: u32 = 3;
    /// The PS/2 (i8042) driver: a keyboard's entry holds raw scancodes (set 1) instead of a HID report, `length` of
    /// them (at most 12), and the ring is never overwritten.
    pub const KIND_PS2: u32 = 4;
    /// Matching by devd (initd's device daemon), for devices that appear while it runs. Kernel-written: 1 while
    /// devd runs. With 0 the driver matches by itself (at boot, before devd exists).
    pub const O_DEVD: usize = 52;
    /// Driver-written: a device to match. The driver fills the fields, then raises `O_ASK_SEQ`, and waits for
    /// `O_ANS_SEQ` to reach it: vendor << 16 | product, class << 16 | subclass << 8 | protocol of the interface,
    /// and its port path (ASCII digits and dots, NUL padded). A device with several interfaces is asked about once for
    /// each; from the second on, `:` and the interface's number follow the path.
    pub const O_ASK_SEQ: usize = 56;
    pub const O_ASK_IDS: usize = 60;
    pub const O_ASK_CLASS: usize = 64;
    pub const O_ASK_PATH: usize = 68;
    pub const ASK_PATH_BYTES: usize = 32;
    /// Kernel-written: the answer, devd's checked against the class (or the kernel's own match): ROLE_*.
    pub const O_ANS_SEQ: usize = 100;
    pub const O_ANS_ROLE: usize = 104;
    pub const ROLE_NONE: u8 = 0;
    pub const ROLE_STORAGE: u8 = 3;
    pub const ROLE_PRINTER: u8 = 4;
    /// Input reports: `EV_SLOTS` entries of `EV_BYTES`: role (ROLE_*), length, which device it came from (its address
    /// and the endpoint; two bytes, a number that is the same as long as the device stays; zeros from PS/2), a keyboard's boot
    /// protocol report, a mouse's [`Motion`] or the keys for the sound (`MEDIA_*`: those that went down, those that were let
    /// go; 8 bytes), four zero bytes.
    /// The kernel's loop can stand still for 10 s (a disk driver that hangs); the ring holds what a person types
    /// meanwhile: 256 keys, down and up.
    pub const EV_AT: usize = 256;
    pub const EV_SLOTS: usize = 512;
    pub const EV_BYTES: usize = 16;
    pub const ROLE_KEYBOARD: u8 = 1;
    pub const ROLE_MOUSE: u8 = 2;
    pub const ROLE_MEDIA: u8 = 5;
    pub const MEDIA_LOUDER: u8 = 1;
    pub const MEDIA_QUIETER: u8 = 2;
    pub const MEDIA_MUTE: u8 = 4;
    pub const MEDIA_PLAY: u8 = 8;
    /// The device description: lines of ASCII, as `usb` prints them.
    pub const DESC_AT: usize = EV_AT + EV_SLOTS * EV_BYTES;
    pub const DESC_BYTES: usize = PRN_AT - DESC_AT;

    /// Printers, driver-written: how often the entries at `PRN_AT` have changed.
    pub const O_PRN_CHANGES: usize = 108;
    /// Kernel-written: the print daemon is to speak with the printer in entry `O_PRN_SLOT`, over the message channel whose
    /// end `O_PRN_LINE` the kernel gave the driver (`LINE_*`). `O_PRN_SEQ` goes up last; the driver sets `O_PRN_TAKEN` to it.
    pub const O_PRN_SEQ: usize = 112;
    pub const O_PRN_SLOT: usize = 116;
    pub const O_PRN_LINE: usize = 120;
    pub const O_PRN_TAKEN: usize = 124;
    /// Kernel-written: which lights of the keyboards are on (`LIGHT_*`, the bits of a USB keyboard's report). The driver tells
    /// every keyboard, also one that comes later; one without lights refuses, and is asked no more.
    pub const O_LIGHTS: usize = 128;
    pub const LIGHT_CAPS: u32 = 2;
    /// The printers on the bus, `PRN_SLOTS` entries of `PRN_BYTES`: how it is spoken to (`WAY_*`), vendor << 16 | product, a
    /// number made from its serial number (0: it has none), its name and the languages it reads (ASCII, NUL padded).
    pub const PRN_AT: usize = BYTES - PRN_SLOTS * PRN_BYTES;
    pub const PRN_SLOTS: usize = 4;
    pub const PRN_BYTES: usize = 256;
    pub const P_WAY: usize = 0;
    pub const P_IDS: usize = 4;
    pub const P_TAG: usize = 8;
    /// Not the driver's: the number the kernel gives the printer for the print service (`printipc`).
    pub const P_NO: usize = 12;
    pub const P_NAME: usize = 16;
    pub const P_NAME_BYTES: usize = 80;
    pub const P_READS: usize = 96;
    pub const P_READS_BYTES: usize = 160;
    pub const WAY_NONE: u32 = 0;
    /// What is sent is printed: in one of the languages it reads.
    pub const WAY_PLAIN: u32 = 1;
    /// It is a web server that speaks IPP, over the wire instead of a network (the USB printer class's protocol 4).
    pub const WAY_IPP: u32 = 2;

    /// Between the print daemon and the driver: the first byte of each message. Either end closes the channel when it is done.
    /// Bytes for the printer, or from one that speaks IPP (from others nothing is passed on).
    pub const LINE_DATA: u8 = 1;
    /// The daemon asks to be told when the printer has taken everything sent so far; the driver says so with the same byte.
    pub const LINE_FLUSH: u8 = 2;
    /// From the driver, at the start and once a second while the printer takes nothing; of a plain printer with its port status
    /// (the class's GET_PORT_STATUS: `PORT_*`).
    pub const LINE_STATUS: u8 = 3;
    /// The daemon is done and closes the channel. Without it the driver takes back what the printer did not take yet, and
    /// resets the printer, which else would take the next job for the rest of this one.
    pub const LINE_BYE: u8 = 4;
    /// From the driver: a pipe failed. Nothing more comes.
    pub const LINE_FAULT: u8 = 5;
    pub const PORT_NO_ERROR: u8 = 1 << 3;
    pub const PORT_SELECTED: u8 = 1 << 4;
    pub const PORT_NO_PAPER: u8 = 1 << 5;

    /// What a mouse or tablet did, as the drivers write it: buttons held (bit 0 the main one), flags (bit 0:
    /// absolute), x and y (little-endian), wheel, pan.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Motion {
        pub buttons: u8,
        /// `x` and `y` are a place on the screen, 0 to 32767 across it, not a distance.
        pub absolute: bool,
        /// To the right, and down.
        pub x: i16, pub y: i16,
        /// Steps of the wheel, down (towards the person) for more than 0, and to the right.
        pub wheel: i8, pub pan: i8,
    }
    impl Motion {
        pub fn record(&self) -> [u8; 8] {
            let (x, y) = (self.x.to_le_bytes(), self.y.to_le_bytes());
            [self.buttons, self.absolute as u8, x[0], x[1], y[0], y[1], self.wheel as u8, self.pan as u8]
        }
        pub fn parse(r: &[u8; 8]) -> Motion {
            Motion { buttons: r[0], absolute: r[1] & 1 != 0, x: i16::from_le_bytes([r[2], r[3]]), y: i16::from_le_bytes([r[4], r[5]]), wheel: r[6] as i8, pan: r[7] as i8 }
        }
    }
}

/// Selectors for `SYS_GETID`.
pub const ID_PID: u64 = 0;
pub const ID_UID: u64 = 1;
pub const ID_DECLARED: u64 = 2;
pub const ID_PARENT: u64 = 3;
pub const ID_GROUP: u64 = 4;
/// Process group and session (ABI 1.5).
pub const ID_PGID: u64 = 5;
pub const ID_SID: u64 = 6;
/// CPU ticks (10 ms) the caller has run, and its nice value plus 20 (ABI 1.5).
pub const ID_TICKS: u64 = 7;
pub const ID_NICE: u64 = 8;
/// The caller's scheduling class with what it inherits from waiters on its priority-inheritance locks (ABI 1.13).
pub const ID_CLASS: u64 = 14;
/// Selectors for `SYS_CLOCK`.
pub const CLOCK_MONOTONIC_MS: u64 = 0;
pub const CLOCK_UNIX_S: u64 = 1;

/// Anonymous memory a process may grow to, in pages (4 MiB), beyond its image and stack.
pub const HEAP_MAX_PAGES: u64 = 1024;
/// Start of the per-process anonymous region (inside the user range).
pub const HEAP_OFFSET: u64 = 0x10_0000_0000;
/// Messages: queue depth per process and largest payload in bytes.
pub const MSG_DEPTH: usize = 4;
pub const MSG_MAX: usize = 120;

/// Error numbers (returned negated).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Errno { Perm = 1, NoEnt = 2, Srch = 3, Intr = 4, BadF = 9, Again = 11, NoMem = 12, Acces = 13, Fault = 14, Exist = 17, Inval = 22, TooBig = 27, NoSpc = 28, Pipe = 32, NoSys = 38, MsgSize = 90 }

impl Errno {
    pub const fn ret(self) -> u64 { (-(self as i64)) as u64 }
    pub const fn text(self) -> &'static str {
        match self {
            Errno::NoEnt => "no such object", Errno::Acces => "access denied", Errno::Exist => "already exists", Errno::TooBig => "too large",
            Errno::Perm => "not permitted", Errno::Srch => "no such process", Errno::Again => "try again", Errno::Intr => "interrupted by a signal",
            Errno::NoMem => "out of memory", Errno::Fault => "bad address", Errno::Inval => "invalid argument",
            Errno::NoSys => "call not implemented", Errno::MsgSize => "message too long",
            Errno::BadF => "no such handle", Errno::Pipe => "the other end is closed",
            Errno::NoSpc => "no space left (volume full or quota used up)",
        }
    }
    pub const fn from_ret(r: u64) -> Option<Errno> {
        match (r as i64).wrapping_neg() {
            2 => Some(Errno::NoEnt), 13 => Some(Errno::Acces), 17 => Some(Errno::Exist), 27 => Some(Errno::TooBig),
            1 => Some(Errno::Perm), 3 => Some(Errno::Srch), 4 => Some(Errno::Intr), 11 => Some(Errno::Again), 12 => Some(Errno::NoMem),
            14 => Some(Errno::Fault), 22 => Some(Errno::Inval), 38 => Some(Errno::NoSys), 90 => Some(Errno::MsgSize),
            9 => Some(Errno::BadF), 32 => Some(Errno::Pipe), 28 => Some(Errno::NoSpc),
            _ => None,
        }
    }
}

/// True when an ABI 1.1 result is an error (the last 4095 values).
pub const fn is_error(r: u64) -> bool { r >= (-4095i64) as u64 }

pub const TABLE: &[Sys] = &[
    Sys { nr: SYS_UP, name: "up", args: "", class: Class::Time, who: Who::Any, about: "milliseconds since boot" },
    Sys { nr: SYS_SAY, name: "say", args: "ptr, len", class: Class::Console, who: Who::Any, about: "write text to the process console" },
    Sys { nr: SYS_END, name: "end", args: "code", class: Class::Process, who: Who::Any, about: "end the process" },
    Sys { nr: SYS_PID, name: "pid", args: "", class: Class::Process, who: Who::Any, about: "process id" },
    Sys { nr: SYS_YIELD, name: "yield", args: "", class: Class::Process, who: Who::Any, about: "give up the rest of the time slice" },
    Sys { nr: SYS_SLEEP, name: "sleep", args: "ms", class: Class::Time, who: Who::Any, about: "sleep for at least ms milliseconds" },
    Sys { nr: SYS_READ, name: "read", args: "buf, cap", class: Class::Console, who: Who::Any, about: "read one console line" },
    Sys { nr: SYS_CALL, name: "call", args: "req, len, reply, cap", class: Class::Service, who: Who::Any, about: "ask the system service (files, users, packages)" },
    Sys { nr: SYS_CPU, name: "cpu", args: "", class: Class::Process, who: Who::Any, about: "CPU the caller is running on" },
    Sys { nr: SYS_CONSOLE_ABI, name: "abi", args: "", class: Class::Process, who: Who::Any, about: "kernel ABI version, major in the high 32 bits (see ABI_MINOR)" },
    Sys { nr: SYS_GETID, name: "getid", args: "which", class: Class::Process, who: Who::Any, about: "0 pid, 1 uid, 2 declared permission bits, 3 parent, 4 thread group, 5 process group, 6 session, 7 CPU ticks, 8 nice plus 20, 9 system-call filter, 10 clock page address" },
    Sys { nr: SYS_CLOCK, name: "clock", args: "which", class: Class::Time, who: Who::Any, about: "0 monotonic ms, 1 Unix seconds" },
    Sys { nr: SYS_MEM_GROW, name: "mem_grow", args: "pages", class: Class::Memory, who: Who::Any, about: "map zeroed anonymous pages; returns their address" },
    Sys { nr: SYS_MEM_INFO, name: "mem_info", args: "", class: Class::Memory, who: Who::Any, about: "pages mapped to the caller, and the anonymous quota" },
    Sys { nr: SYS_MSG_SEND, name: "msg_send", args: "pid, ptr, len", class: Class::Ipc, who: Who::Any, about: "queue a message for a process of the same user (or from the admin, or from init for a service it started); pid 0 rings the kernel's doorbell, for servers the kernel started only (no data, ABI 1.9)" },
    Sys { nr: SYS_MSG_RECV, name: "msg_recv", args: "buf, cap", class: Class::Ipc, who: Who::Any, about: "take the oldest message; sender pid first (4 bytes); timeout ms in the third argument blocks (ABI 1.2)" },
    Sys { nr: SYS_GETRANDOM, name: "getrandom", args: "buf, len", class: Class::Process, who: Who::Any, about: "fill a buffer (up to 256 bytes) from the kernel's ChaCha20 generator, seeded from the CPU generator mixed with the entropy pool, or the pool alone (ABI 1.2; never NoSys since 1.7)" },
    Sys { nr: SYS_KILL, name: "kill", args: "pid, sig", class: Class::Process, who: Who::Any, about: "send a signal (0 or 9 ends it; 19 stops it, 18 continues it; 1, 2, 10, 12, 15, 17, 20 run its handler or default action) to a process of the same user (admin: any user process); KILL_GROUP: pid is a process group; drivers, the kernel and initd are protected" },
    Sys { nr: SYS_SIGACTION, name: "sigaction", args: "sig, handler, trampoline", class: Class::Process, who: Who::Any, about: "set a signal handler (0 default, 1 ignore); the kernel enters trampoline(sig, handler, frame) on the caller's stack; returns the old handler (ABI 1.5)" },
    Sys { nr: SYS_SIGMASK, name: "sigmask", args: "how, mask", class: Class::Process, who: Who::Any, about: "block, unblock or set the process's blocked signals and return the old set; blocked signals stay pending, default action included; KILL and STOP cannot be blocked (ABI 1.13)" },
    Sys { nr: SYS_SIGRETURN, name: "sigreturn", args: "frame", class: Class::Process, who: Who::Any, about: "end a signal handler and resume where the signal arrived; a call it interrupted returns Intr (ABI 1.5)" },
    Sys { nr: SYS_SETPGID, name: "setpgid", args: "pid, pgid", class: Class::Process, who: Who::Any, about: "move the caller or one of its children into a process group of the same session (ABI 1.5)" },
    Sys { nr: SYS_SETSID, name: "setsid", args: "", class: Class::Process, who: Who::Any, about: "start a new session and process group led by the caller (not already a group leader) (ABI 1.5)" },
    Sys { nr: SYS_NICE, name: "nice", args: "pid, value", class: Class::Process, who: Who::Any, about: "set the nice value (-20 to 19) of a process of the same user; lowering it needs the admin; children inherit it; returns the old value plus 20 (ABI 1.5)" },
    Sys { nr: SYS_MEM_SHRINK, name: "mem_shrink", args: "pages", class: Class::Memory, who: Who::Any, about: "release the newest anonymous pages (ABI 1.2)" },
    Sys { nr: SYS_SPAWN, name: "spawn", args: "name, len, flags, handle", class: Class::Process, who: Who::Any, about: "start a signed system program as a child of the caller (same user, at most 8 children); with SPAWN_PATH, a signed program or package file by absolute path, read with the caller's access (ABI 1.5); with SPAWN_HANDLE the handle in the fourth argument moves to the child as its handle 0 (ABI 1.6); with SPAWN_ARGS the fifth and sixth arguments are its argument and environment block (ABI 1.13); returns its pid" },
    Sys { nr: SYS_EXEC, name: "exec", args: "name, len, flags, _, args, args_len", class: Class::Process, who: Who::Any, about: "replace the calling program with a signed system program, or with SPAWN_PATH a signed program or package file read with the caller's rights; keeps pid, parent, group, session, handles, filter and path limits; SPAWN_ARGS as for spawn; only from a single-threaded process (ABI 1.13)" },
    Sys { nr: SYS_LIMIT, name: "limit", args: "pid, kind, value", class: Class::Process, who: Who::Any, about: "lower a resource limit of the caller (pid 0) or of an own child: 1 CPU seconds from now, 2 memory pages (heap and mappings), 3 system-call groups kept; limits only go down; returns the limit in force (ABI 1.19)" },
    Sys { nr: SYS_TRACE, name: "trace", args: "op, pid, buf, cap", class: Class::Process, who: Who::Any, about: "trace the system calls of a process of the same user (admin: any user process): 1 start, 2 stop, 3 read the recorded calls as 48-byte records (tid, nr, three arguments, result, ms; result u64::MAX: it blocked); Srch once it ended and all were read (ABI 1.14)" },
    Sys { nr: SYS_OVERCOMMIT, name: "overcommit", args: "mode, ratio", class: Class::Memory, who: Who::Any, about: "read (mode 255) or, as the admin, set the commit policy: 0 heuristic (budget x ratio% + swap, default 300), 1 strict (budget + swap), 2 no system-wide limit; returns the previous mode | ratio << 8 (ABI 1.13)" },
    Sys { nr: SYS_CPU_SHARES, name: "cpu_shares", args: "uid, shares", class: Class::Process, who: Who::Any, about: "read (shares 0) or, as the admin, set an account's CPU weight (16..=16384, default 1024), which its busy programs share; returns the previous weight (ABI 1.13)" },
    Sys { nr: SYS_ARGS, name: "args", args: "buf, len", class: Class::Process, who: Who::Any, about: "copy the caller's argument and environment block (NUL-separated arguments, an empty entry, then NAME=value entries) into buf; returns its whole length (ABI 1.13)" },
    Sys { nr: SYS_WAIT, name: "wait", args: "pid, status, flags", class: Class::Process, who: Who::Any, about: "collect a finished child (pid 0 = any); 64-bit exit code written to status; WNOHANG avoids blocking; WNOTIFY asks for an `exit <pid>` message from pid 0 whenever a child ends (ABI 1.5); WUNTRACED and WCONTINUED also report a child that stopped or continued, as pid + WAIT_STOPPED or WAIT_CONTINUED with the signal as status (ABI 1.13)" },
    Sys { nr: SYS_THREAD, name: "thread", args: "entry, stack_top, arg", class: Class::Process, who: Who::Any, about: "start a thread in the caller's address space (at most 8); returns its id" },
    Sys { nr: SYS_FUTEX, name: "futex", args: "addr, op, value, timeout_ms", class: Class::Process, who: Who::Any, about: "0 wait while *addr == value, 1 wake up to value waiters, 2 lock and 3 unlock a priority-inheritance lock (ABI 1.13); threads of one process only" },
    Sys { nr: SYS_SETPRIO, name: "setprio", args: "pid, class", class: Class::Process, who: Who::Any, about: "0 low, 1 normal, 2 high (admin only), 3 real-time (admin only, 95% of each CPU at most); returns the previous class" },
    Sys { nr: SYS_AFFINITY, name: "affinity", args: "pid, cpu", class: Class::Process, who: Who::Any, about: "pin a process to one CPU, or 255 for any; CPU 0 is admin only" },
    Sys { nr: SYS_RLIMIT_CPU, name: "rlimit_cpu", args: "seconds", class: Class::Process, who: Who::Any, about: "stop the caller after that much more CPU time; a limit can only be lowered" },
    Sys { nr: SYS_SET_TLS, name: "set_tls", args: "base", class: Class::Memory, who: Who::Any, about: "set the thread-local base (FS) for the calling thread" },
    Sys { nr: SYS_MMAP, name: "mmap", args: "addr, len, prot, flags, object, len2", class: Class::Memory, who: Who::Any, about: "map anonymous (demand-zero), shared-memory (MAP_SHM, id; MAP_PRIVATE = copy-on-write) or file (MAP_FILE, path, path length; private, as the file was at map time, or with MAP_SHARED its page-cache entry, ABI 1.5) pages with a guard page each side; MAP_FIXED maps anonymous or shared pages at addr if it is free (ABI 1.5); returns the address (ABI 1.4)" },
    Sys { nr: SYS_MUNMAP, name: "munmap", args: "addr, len", class: Class::Memory, who: Who::Any, about: "unmap pages of mmap regions (a shared region only whole); only while the process has no other threads" },
    Sys { nr: SYS_MPROTECT, name: "mprotect", args: "addr, len, prot", class: Class::Memory, who: Who::Any, about: "change read/write protection of mmap pages; PROT_EXEC makes private anonymous pages executable and read-only, never writable and executable at once, not for apps (ABI 1.5)" },
    Sys { nr: SYS_CHAN_CREATE, name: "chan_create", args: "out", class: Class::Ipc, who: Who::Any, about: "make a channel; writes its two endpoint handles (u32 each) to out (ABI 1.6)" },
    Sys { nr: SYS_CHAN_WRITE, name: "chan_write", args: "handle, buf, len, handles, count", class: Class::Ipc, who: Who::Any, about: "queue a message of up to 4096 bytes and up to 4 handles, which move to the reader; Again when 16 are queued, Pipe when the other end is closed (ABI 1.6)" },
    Sys { nr: SYS_CHAN_READ, name: "chan_read", args: "handle, buf, cap, handles, hcap", class: Class::Ipc, who: Who::Any, about: "take the next message: returns its length, with the number of handles received in the high 32 bits; Again when empty, Pipe when empty and the other end is closed (ABI 1.6)" },
    Sys { nr: SYS_CHAN_WAIT, name: "chan_wait", args: "handles, count, ms", class: Class::Ipc, who: Who::Any, about: "wait until one of up to 8 handles (or WAIT_MAILBOX, the message queue) has a message or a closed peer; returns its index; Again after ms (0 polls, MSG_FOREVER waits) (ABI 1.6)" },
    Sys { nr: SYS_HANDLE_CLOSE, name: "handle_close", args: "handle", class: Class::Ipc, who: Who::Any, about: "close a handle; the other end sees Pipe once it has read what is left (ABI 1.6)" },
    Sys { nr: SYS_PIPE_CREATE, name: "pipe_create", args: "out", class: Class::Ipc, who: Who::Any, about: "make a pipe, a one-way byte stream of up to 64 KiB; writes its read and write handles (u32 each) to out; chan_write and chan_read move bytes on it, chan_wait waits for bytes or for room (ABI 1.7)" },
    Sys { nr: SYS_SOCK_LISTEN, name: "sock_listen", args: "name, len, flags", class: Class::Ipc, who: Who::Any, about: "make a local socket listener named by up to 64 bytes; SOCK_PUBLIC lets every user connect, else the caller's user and the admin; Exist if the name is taken; the name goes when the handle closes; returns its handle (ABI 1.7)" },
    Sys { nr: SYS_SOCK_CONNECT, name: "sock_connect", args: "name, len", class: Class::Ipc, who: Who::Any, about: "connect to a local socket listener: returns the handle of a two-way byte stream whose other end waits for sock_accept; NoEnt, Acces, or Again when 8 are waiting (ABI 1.7)" },
    Sys { nr: SYS_SOCK_ACCEPT, name: "sock_accept", args: "listener, out", class: Class::Ipc, who: Who::Any, about: "take the next connection: returns its handle and writes the connector's pid and uid (u32 each) to out unless it is 0; Again when none; chan_wait on a listener waits for one (ABI 1.7)" },
    Sys { nr: SYS_CALL_ASYNC, name: "call_async", args: "req, len, handle, tag", class: Class::Service, who: Who::Any, about: "hand a request to the system service and go on; the answer comes as a message on the channel of handle: tag, full length, then up to 4088 bytes; at most 8 outstanding (ABI 1.7)" },
    Sys { nr: SYS_CALL_CANCEL, name: "call_cancel", args: "handle, tag", class: Class::Service, who: Who::Any, about: "withdraw a call_async request that has not begun or that waits for a lock or a connection: no answer comes; Again if it is being carried out, NoEnt if it was answered or never sent (ABI 1.26)" },
    Sys { nr: SYS_ABI_QUERY, name: "abi_query", args: "nr", class: Class::Process, who: Who::Any, about: "the minor ABI version that added call nr, with its filter group in bits 32 and up; NoSys if there is no such call (ABI 1.7)" },
    Sys { nr: SYS_RESTRICT, name: "restrict", args: "allow, flags", class: Class::Process, who: Who::Any, about: "system-call filter: keep only the groups of calls in allow (ALLOW_* bits; the set only shrinks, threads share it, children inherit it); others return Perm, or with RESTRICT_KILL end the process with code -31; returns the set in force (ABI 1.7)" },
    Sys { nr: SYS_UNVEIL, name: "unveil", args: "path, len, mode", class: Class::Process, who: Who::Any, about: "path limits: once a process names a path, files outside the paths it named cannot be reached (UNVEIL_READ, UNVEIL_WRITE, 0 hides; the longest match decides; up to 16); unveil(0, 0, 0) locks them; threads share them, children inherit them (ABI 1.8)" },
    Sys { nr: SYS_SETUID, name: "setuid", args: "mode, uid", class: Class::Process, who: Who::Any, about: "change user ids: SETUID_EFFECTIVE switches the effective id, SETUID_ALL sets real, effective and saved ids (gives up the rest); without admin rights only to an id already held; threads share them, children inherit them (ABI 1.9)" },
    Sys { nr: SYS_POWER, name: "power", args: "op, a, b, name", class: Class::Service, who: Who::Any, about: "ask the power daemon: hold or release a sleep assertion, register for sleep and wake notices and acknowledge them, change a setting or sleep now (admin), collect an answer by its ticket, read the power status (ABI 1.10)" },
    Sys { nr: SYS_SOUND, name: "sound", args: "op, a, b, c", class: Class::Service, who: Who::Any, about: "make a stream of sound, end it, or say there is something new in it; the sound daemon reads what streams there are and starts and stops the card (ABI 1.38)" },
    Sys { nr: SYS_HELPER, name: "helper_open", args: "kind, handle_and_pages", class: Class::Service, who: Who::Any, about: "a locked-in process of the system's that works for the caller alone (a PDF document's reader, a GPU worker): the handle of a channel to it, with the number of the memory they share in bits 32 and up (ABI 1.40); with HELPER_MORE the number of more memory between the caller and its GPU worker (ABI 1.46)" },
    Sys { nr: SYS_GPU_KICK, name: "gpu_kick", args: "", class: Class::Service, who: Who::Any, about: "a GPU worker has put something into its box: wakes the display driver (ABI 1.46)" },
    Sys { nr: SYS_MSYNC, name: "msync", args: "addr", class: Class::Memory, who: Who::Any, about: "write a file mapping made with MAP_WRITEBACK back to the same live pathname incarnation, with the caller's write rights; the file keeps its length (ABI 1.5)" },
    Sys { nr: SYS_SHM_OPEN, name: "shm_open", args: "name, len, pages, flags", class: Class::Memory, who: Who::Any, about: "create (SHM_CREATE, SHM_EXCL) or open a named shared object of the caller's user; returns its id" },
    Sys { nr: SYS_SHM_UNLINK, name: "shm_unlink", args: "name, len", class: Class::Memory, who: Who::Any, about: "remove a shared object's name; its pages are freed when the last mapping goes" },
    Sys { nr: SYS_MEM_STAT, name: "mem_stat", args: "which", class: Class::Memory, who: Who::Any, about: "0 user pages in use, 1 system budget, 2 caller mapped pages, 3 caller regions, 4 out-of-memory kills, 5 demand faults, 6 shared pages, 7 free kernel heap in pages, 8 caller pages in swap, 9 swap bytes, 10 swap-ins, 11 caller huge pages, 12 pages reclaimed under pressure, 13 pages on disk, 14 disk reads, 15 disk writes, 16 TLB shootdowns, 23-28 block cache hits, misses, blocks read ahead, read-ahead used, blocks held, device read requests, 29-31 service requests served, deferred to the next pass, asynchronous answers delivered, 32-34 server wake-ups measured, average and worst wake-to-run latency in microseconds, 35 busy CPUs preempted for a woken server, 36 kernel doorbell rings, 37-39 write requests to all disks, blocks written, flushes, 40 pages the caller may map in all" },
    Sys { nr: SYS_PAGEOUT, name: "pageout", args: "addr, len, flags", class: Class::Memory, who: Who::Any, about: "compress idle anonymous pages of the caller into the in-memory swap, returns pages moved" },
    Sys { nr: SYS_SVC_REPORT, name: "svc_report", args: "ptr, len, kind", class: Class::Service, who: Who::Any, about: "service managers only: publish the unit table that `services` shows (kind 0, at most 2048 bytes, ABI 1.5) or the per-unit details of `services status` (kind 1, at most 16384 bytes, ABI 1.19); initd alone: keep bytes for the service manager that comes after it (kind 2, at most 32768 bytes) and read them back (kind 3; both ABI 1.27)" },
    Sys { nr: SYS_DEV, name: "dev", args: "buf, cap", class: Class::Driver, who: Who::Driver, about: "granted device ids, BARs and how its interrupt is wired" },
    Sys { nr: SYS_CFG, name: "cfg", args: "offset, value", class: Class::Driver, who: Who::Driver, about: "PCI config register" },
    Sys { nr: SYS_MAP, name: "map", args: "bar", class: Class::Driver, who: Who::Driver, about: "map a memory BAR" },
    Sys { nr: SYS_DMA, name: "dma", args: "pages", class: Class::Driver, who: Who::Driver, about: "contiguous DMA memory" },
    Sys { nr: SYS_PHYS, name: "phys", args: "address", class: Class::Driver, who: Who::Driver, about: "physical address of DMA or screen memory" },
    Sys { nr: SYS_SCREEN, name: "screen", args: "op, buf", class: Class::Driver, who: Who::Driver, about: "screen buffer handoff to a display driver" },
    Sys { nr: SYS_PROBE_READ, name: "probe_read", args: "offset", class: Class::Driver, who: Who::Driver, about: "diagnostic GPU register read (probe image only)" },
    Sys { nr: SYS_VCS_PROBE, name: "vcs_probe", args: "", class: Class::Driver, who: Who::Driver, about: "diagnostic video-engine probe (probe image only)" },
    Sys { nr: SYS_NIC, name: "nic", args: "op, address", class: Class::Driver, who: Who::Driver, about: "register the DMA mailbox of a network driver (op 0)" },
    Sys { nr: SYS_BLK, name: "blk", args: "op, address", class: Class::Driver, who: Who::Driver, about: "register the DMA mailbox of a storage driver (op 0; ABI 1.9)" },
    Sys { nr: SYS_SND, name: "snd", args: "op, address", class: Class::Driver, who: Who::Driver, about: "register the DMA mailbox of a sound driver (op 0; ABI 1.9)" },
    Sys { nr: SYS_USB, name: "usb", args: "op, address", class: Class::Driver, who: Who::Driver, about: "register a driver mailbox: USB host input and device list (op 0; ABI 1.9), character device (op 1), BMC sensors (op 2; ABI 1.25)" },
    Sys { nr: SYS_PIO, name: "pio", args: "port, op, value", class: Class::Driver, who: Who::Driver, about: "read or write one I/O port of the caller's own device (an I/O BAR; ABI 1.9)" },
    Sys { nr: SYS_DRV_PM, name: "drv_pm", args: "op, seq, ok", class: Class::Driver, who: Who::Driver, about: "the driver power contract: 0 take it, 2 poll for a suspend or resume request ((step << 32) | seq, or 0), 1 answer request seq with ok 1 or 0 (ABI 1.20)" },
];

pub fn lookup(nr: u64) -> Option<&'static Sys> { TABLE.iter().find(|s| s.nr == nr) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numbers_and_names_are_unique() {
        for (i, a) in TABLE.iter().enumerate() {
            for b in &TABLE[i + 1..] { assert_ne!(a.nr, b.nr); assert_ne!(a.name, b.name); }
        }
    }
    #[test]
    fn errno_round_trips() {
        for e in [Errno::Intr, Errno::NoEnt, Errno::Acces, Errno::Exist, Errno::TooBig, Errno::Perm, Errno::Srch, Errno::Again, Errno::NoMem, Errno::Fault, Errno::Inval, Errno::NoSys, Errno::MsgSize] {
            assert!(is_error(e.ret())); assert_eq!(Errno::from_ret(e.ret()), Some(e));
        }
        assert!(!is_error(0) && !is_error(4096) && !is_error(1 << 40));
    }
    #[test]
    fn lookup_finds_calls() { assert_eq!(lookup(SYS_MEM_GROW).unwrap().name, "mem_grow"); assert!(lookup(0x01).is_none()); }
    #[test]
    fn every_call_has_a_filter_group() {
        let basic = [SYS_UP, SYS_END, SYS_PID, SYS_YIELD, SYS_SLEEP, SYS_CPU, SYS_CONSOLE_ABI, SYS_GETID, SYS_CLOCK, SYS_MEM_INFO, SYS_MEM_STAT,
            SYS_GETRANDOM, SYS_SIGRETURN, SYS_WAIT, SYS_FUTEX, SYS_RLIMIT_CPU, SYS_RESTRICT, SYS_ABI_QUERY, SYS_UNVEIL, SYS_SETUID, SYS_ARGS, SYS_LIMIT];
        for c in TABLE.iter() {
            let g = needs(c.nr, 0, 0);
            assert_eq!(g == 0, basic.contains(&c.nr), "{}", c.name);
            assert_eq!(g == ALLOW_DRIVER, matches!(c.who, Who::Driver), "{}", c.name);
            assert_eq!(g & !ALLOW_ALL, 0);
        }
        assert_eq!(needs(SYS_MMAP, 0, MAP_SHM), ALLOW_MEMORY);
        assert_eq!(needs(SYS_MMAP, 0, MAP_FILE), ALLOW_FILES);
        assert_eq!(needs(SYS_SPAWN, SPAWN_PATH, 0), ALLOW_PROC | ALLOW_FILES);
        assert_eq!(needs(SYS_SPAWN, SPAWN_HANDLE, 0), ALLOW_PROC);
        assert_eq!(needs(SYS_SPAWN, SPAWN_ARGS, 0), ALLOW_PROC);
        assert_eq!(needs(SYS_EXEC, SPAWN_PATH, 0), ALLOW_PROC | ALLOW_FILES);
    }
    #[test]
    fn every_call_has_a_version_and_a_unique_number() {
        for (i, c) in TABLE.iter().enumerate() {
            let v = since(c.nr).unwrap_or_else(|| panic!("{} has no version", c.name));
            assert!(v <= ABI_MINOR, "{}", c.name);
            assert!(TABLE[..i].iter().all(|d| d.nr != c.nr && d.name != c.name), "{} twice", c.name);
        }
        assert_eq!(since(0x01), None);
        assert_eq!(since(SYS_POWER), Some(10));
        assert_eq!(since(SYS_SIGMASK), Some(13));
        assert_eq!(since(SYS_TRACE), Some(14));
        assert_eq!(since(SYS_CALL_CANCEL), Some(26));
        assert_eq!(since(SYS_SOUND), Some(38));
        assert_eq!(since(SYS_HELPER), Some(40));
        assert_eq!(since(SYS_GPU_KICK), Some(46));
    }
    #[test]
    fn trace_records_round_trip() {
        let r = TraceRecord { tid: 7, nr: SYS_SLEEP as u32, a0: 250, a1: u64::MAX - 1, a2: 3, ret: TRACE_BLOCKED, ms: 123456 };
        assert_eq!(TraceRecord::from_bytes(&r.to_bytes()), Some(r));
        assert_eq!(TraceRecord::from_bytes(&[0; TRACE_RECORD - 1]), None);
        assert_eq!(call_name(SYS_TRACE), Some("trace"));
        assert_eq!(call_name(SYS_SLEEP), Some("sleep"));
        assert_eq!(needs(SYS_TRACE, 0, 0), ALLOW_SIGNAL);
    }
}
