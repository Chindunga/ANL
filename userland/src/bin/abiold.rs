//! An old client: a program written against ABI 1.0 and 1.1, with those versions' numbers and meanings frozen
//! here. It does not use the current system-call table (`sysabi`). Each check is a promise the
//! compatibility policy (docs/ABI-POLICY.md) makes to programs built long ago: a number keeps its meaning,
//! a 1.0 call still fails with the historic `u64::MAX`, a 1.1 call still fails with a negative errno, and a
//! newer kernel still reports major version 1. (The program's start-up code is the current runtime's; the
//! checks are the program body.) Prints one line per failure and a summary.
#![no_std]
#![no_main]
use aurora_userland::{entry, Line};
entry!(main);

// ABI 1.0 (frozen).
const UP: u64 = 0x42;
const SAY: u64 = 0x49;
const PID: u64 = 0x64;
const YIELD: u64 = 0x65;
const SLEEP: u64 = 0x66;
const CPU: u64 = 0x69;
const ABI: u64 = 0x6a;
const FAIL_1_0: u64 = u64::MAX;
// ABI 1.1 (frozen).
const GETID: u64 = 0x70;
const CLOCK: u64 = 0x71;
const MEM_GROW: u64 = 0x72;
const MEM_INFO: u64 = 0x73;
const MSG_SEND: u64 = 0x74;
const MSG_RECV: u64 = 0x75;
const ESRCH: u64 = (-3i64) as u64;
const EAGAIN: u64 = (-11i64) as u64;
const EFAULT: u64 = (-14i64) as u64;
const EINVAL: u64 = (-22i64) as u64;

fn sys(nr: u64, a: u64, b: u64, c: u64) -> u64 {
    let r: u64;
    unsafe { core::arch::asm!("int 0x80", inlateout("rax") nr => r, in("rdi") a, in("rsi") b, in("rdx") c, in("r10") 0u64, options(nostack)); }
    r
}

struct Check { failed: u32, passed: u32 }
impl Check {
    fn ok(&mut self, what: &str, good: bool, got: u64) {
        if good { self.passed += 1; } else { self.failed += 1; Line::new().s("abiold: FAIL ").s(what).s(" (got ").hex(got).s(")").say(); }
    }
}

fn main() -> i32 {
    let mut c = Check { failed: 0, passed: 0 };
    // 1.0: version, identity, time, scheduling.
    let v = sys(ABI, 0, 0, 0);
    c.ok("abi reports major version 1", v >> 32 == 1, v);
    c.ok("abi minor is at least 1", v & 0xFFFF_FFFF >= 1, v);
    let pid = sys(PID, 0, 0, 0);
    c.ok("pid is not 0", pid != 0 && pid < 1 << 32, pid);
    let t0 = sys(UP, 0, 0, 0);
    c.ok("yield returns", sys(YIELD, 0, 0, 0) != FAIL_1_0, 0);
    c.ok("sleep 50 ms returns", sys(SLEEP, 50, 0, 0) != FAIL_1_0, 0);
    let t1 = sys(UP, 0, 0, 0);
    c.ok("up advances across a 50 ms sleep", t1 >= t0 + 50 && t1 < t0 + 5000, t1.wrapping_sub(t0));
    let cpu = sys(CPU, 0, 0, 0);
    c.ok("cpu is a small number", cpu < 64, cpu);
    // 1.0: say writes and counts; a bad pointer fails with u64::MAX and the program carries on.
    let msg = b"abiold: an ABI 1.0 say\n";
    let n = sys(SAY, msg.as_ptr() as u64, msg.len() as u64, 0);
    c.ok("say returns the bytes written", n == msg.len() as u64, n);
    let n = sys(SAY, 0xFFFF_8000_0000_0000, 16, 0);
    c.ok("say from a kernel address fails with u64::MAX", n == FAIL_1_0, n);
    let n = sys(SAY, 0x10, 16, 0);
    c.ok("say from an unmapped address fails with u64::MAX", n == FAIL_1_0, n);
    // 1.0: a number that never was a call fails with u64::MAX.
    for nr in [0x00u64, 0x41, 0x43, 0x6b, 0xff, 0x1_0000] {
        let r = sys(nr, 1, 2, 3);
        c.ok("an unknown number fails with u64::MAX", r == FAIL_1_0, nr);
    }
    // 1.1: negative errno on failure, values unchanged.
    let id = sys(GETID, 0, 0, 0);
    c.ok("getid 0 is the pid", id == pid, id);
    let m = sys(CLOCK, 0, 0, 0);
    c.ok("clock 0 is milliseconds since boot", m >= t1 && m < t1 + 5000, m);
    let u = sys(CLOCK, 1, 0, 0);
    c.ok("clock 1 is Unix seconds after 2020", u > 1_577_836_800 && u < 1 << 40, u);
    let e = sys(CLOCK, 99, 0, 0);
    c.ok("clock of an unknown clock fails with -EINVAL", e == EINVAL, e);
    let before = sys(MEM_INFO, 0, 0, 0) & 0xFFFF_FFFF;
    let a = sys(MEM_GROW, 2, 0, 0);
    c.ok("mem_grow 2 returns an address", a != 0 && a < 1 << 47 && a & 0xFFF == 0, a);
    if a != 0 && a < 1 << 47 {
        unsafe { core::ptr::write_volatile((a + 4096) as *mut u64, 0x5a5a); }
        let r = unsafe { core::ptr::read_volatile((a + 4096) as *const u64) };
        c.ok("mem_grow pages are writable", r == 0x5a5a, r);
    }
    let after = sys(MEM_INFO, 0, 0, 0) & 0xFFFF_FFFF;
    c.ok("mem_info counts the new pages", after >= before + 2, after.wrapping_sub(before));
    let e = sys(MEM_GROW, 0, 0, 0);
    c.ok("mem_grow 0 fails with a negative errno", (e as i64) < 0 && (e as i64) > -4096, e);
    let mut buf = [0u8; 64];
    let e = sys(MSG_RECV, buf.as_mut_ptr() as u64, buf.len() as u64, 0);
    c.ok("msg_recv with nothing queued fails with -EAGAIN", e == EAGAIN, e);
    let e = sys(MSG_RECV, 0x10, 64, 0);
    c.ok("msg_recv into an unmapped buffer fails with -EFAULT", e == EFAULT, e);
    let e = sys(MSG_SEND, 0x7FFF_FFF0, msg.as_ptr() as u64, 4);
    c.ok("msg_send to no such process fails with -ESRCH", e == ESRCH, e);
    Line::new().s("abiold: ABI 1.0 and 1.1 client on ABI 1.").u(v & 0xFFFF_FFFF).s("; ").u(c.passed as u64).s(" checks passed, ").u(c.failed as u64).s(" failed").say();
    if c.failed == 0 { 0 } else { 1 }
}
