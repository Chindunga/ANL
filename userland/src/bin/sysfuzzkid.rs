//! One `sysfuzz` child: makes system calls with random numbers and arguments, mixing small values, sizes
//! near limits, addresses of its own memory (valid, unaligned, past the end), kernel addresses and
//! non-canonical ones. It leaves its parent alone (own session, no signals to the parent) and avoids
//! only `end`, so that it keeps going.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self as s};
entry!(main);

const CALLS: usize = 3000;
static mut BUF: [u8; 16384] = [0; 16384];

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn below(&mut self, n: u64) -> u64 { self.next() % n }
}

fn arg(r: &mut Rng, buf: u64, stack: u64) -> u64 {
    match r.below(16) {
        0 => 0,
        1 => r.below(8),
        2 => r.below(4096),
        3 => u64::MAX,
        4 => u64::MAX - r.below(4096),
        5 => 1 << r.below(64),
        6 => buf + r.below(16384),
        7 => buf + 16384 - r.below(64),
        8 => buf & !0xFFF,
        9 => stack - r.below(2048),
        10 => 0xFFFF_8000_0000_0000 + (r.below(1 << 30) << 12),
        11 => 0x0000_8000_0000_0000 + r.below(1 << 20),
        12 => r.below(1 << 47) & !0xFFF,
        13 => (r.below(64) + 1) * 4096,
        14 => 0x8000_0000_0000_0000 | r.below(1 << 32),
        _ => r.next(),
    }
}

const NUMBERS: &[u64] = &[
    s::SYS_UP, s::SYS_SAY, s::SYS_PID, s::SYS_YIELD, s::SYS_SLEEP, s::SYS_READ, s::SYS_CALL, s::SYS_CPU, s::SYS_CONSOLE_ABI, s::SYS_GETID, s::SYS_CLOCK,
    s::SYS_MEM_GROW, s::SYS_MEM_INFO, s::SYS_MSG_SEND, s::SYS_MSG_RECV, s::SYS_GETRANDOM, s::SYS_KILL, s::SYS_MEM_SHRINK, s::SYS_SPAWN, s::SYS_WAIT,
    s::SYS_THREAD, s::SYS_FUTEX, s::SYS_SETPRIO, s::SYS_AFFINITY, s::SYS_RLIMIT_CPU, s::SYS_SET_TLS, s::SYS_MMAP, s::SYS_MUNMAP, s::SYS_MPROTECT,
    s::SYS_SHM_OPEN, s::SYS_SHM_UNLINK, s::SYS_MEM_STAT, s::SYS_PAGEOUT, s::SYS_SVC_REPORT, s::SYS_SIGACTION, s::SYS_SIGRETURN, s::SYS_SETPGID,
    s::SYS_SETSID, s::SYS_NICE, s::SYS_MSYNC, s::SYS_CHAN_CREATE, s::SYS_CHAN_WRITE, s::SYS_CHAN_READ, s::SYS_CHAN_WAIT, s::SYS_HANDLE_CLOSE,
    s::SYS_PIPE_CREATE, s::SYS_SOCK_LISTEN, s::SYS_SOCK_CONNECT, s::SYS_SOCK_ACCEPT, s::SYS_RESTRICT, s::SYS_ABI_QUERY, s::SYS_CALL_ASYNC,
    s::SYS_UNVEIL, s::SYS_DEV, s::SYS_CFG, s::SYS_MAP, s::SYS_DMA, s::SYS_PHYS, s::SYS_SCREEN, s::SYS_PROBE_READ, s::SYS_VCS_PROBE, s::SYS_NIC,
    s::SYS_SOUND, s::SYS_HELPER, s::SYS_GPU_KICK,
];

fn main() -> i32 {
    let me = pid();
    let parent = parent();
    syscall(s::SYS_SETSID, 0, 0);
    let mut seed = [0u8; 8];
    let _ = random(&mut seed);
    let mut r = Rng(u64::from_le_bytes(seed) | 1);
    let buf = core::ptr::addr_of_mut!(BUF) as u64;
    let local = 0u64;
    let stack = &local as *const u64 as u64;
    for _ in 0..CALLS {
        let n = if r.below(10) == 0 { r.below(0x100) } else { NUMBERS[r.below(NUMBERS.len() as u64) as usize] };
        if n == s::SYS_END { continue; }
        let mut a = [0u64; 6];
        for x in a.iter_mut() { *x = arg(&mut r, buf, stack); }
        match n {
            // Leave the parent and its group alone; keep console output short; do not sleep for long.
            s::SYS_KILL => { if a[0] as u32 as u64 == parent || a[0] == 0 || a[1] & s::KILL_GROUP != 0 { a[0] = me; a[1] &= !s::KILL_GROUP; } }
            s::SYS_SETPGID => { if a[0] as u32 as u64 == parent { a[0] = 0; } }
            s::SYS_SAY => a[1] %= 48,
            s::SYS_SLEEP => a[0] %= 50,
            _ => {}
        }
        syscall6(n, a[0], a[1], a[2], a[3], a[4], a[5]);
    }
    0
}
