//! System-call conformance: checks the running kernel against the system-call table this program was built
//! with (`abi/syscall.rs`, from which `docs/SYSCALLS.md` is generated). Every call in the table must be known
//! to the kernel with the same ABI version and filter group, every other number must be refused, and a set
//! of documented errors must come back as documented. Prints one line per failure and a summary.
#![no_std]
#![no_main]
use aurora_userland::sysabi::{self as s, Errno};
use aurora_userland::*;
entry!(main);

struct Check { failed: u32, passed: u32 }

impl Check {
    fn expect(&mut self, what: &str, got: u64, want: u64) {
        if got == want { self.passed += 1; } else {
            self.failed += 1;
            Line::new().s("abiconf: FAIL ").s(what).s(": got ").hex(got).s(", expected ").hex(want).say();
        }
    }
}

fn main() -> i32 {
    let mut c = Check { failed: 0, passed: 0 };
    // 1. Every call of the table, as the kernel reports it.
    for call in s::TABLE {
        let r = syscall(s::SYS_ABI_QUERY, call.nr, 0);
        let want = s::since(call.nr).map_or(Errno::NoSys.ret(), |v| v as u64 | (s::needs(call.nr, 0, 0) as u64) << 32);
        c.expect(call.name, r, want);
    }
    // 2. Numbers that are not calls: unknown to `abi_query`, and refused with the historic u64::MAX.
    let mut unknown = 0;
    for nr in 0..0x100u64 {
        if s::TABLE.iter().any(|t| t.nr == nr) { continue; }
        unknown += 1;
        c.expect("abi_query of a number that is no call", syscall(s::SYS_ABI_QUERY, nr, 0), Errno::NoSys.ret());
        c.expect("a number that is no call", syscall(nr, 0, 0), u64::MAX);
    }
    // 3. Documented errors.
    let mut buf = [0u8; 16];
    c.expect("getrandom of 0 bytes", syscall(s::SYS_GETRANDOM, buf.as_mut_ptr() as u64, 0), Errno::Inval.ret());
    c.expect("getrandom into an unmapped page", syscall(s::SYS_GETRANDOM, 0x1000, 16), Errno::Fault.ret());
    c.expect("getrandom of 16 bytes", syscall(s::SYS_GETRANDOM, buf.as_mut_ptr() as u64, 16), 16);
    c.expect("kill of a process that does not exist", syscall(s::SYS_KILL, 0x7fff_fff0, 0), Errno::Srch.ret());
    c.expect("kill with an unknown signal", syscall(s::SYS_KILL, pid(), 31), Errno::Inval.ret());
    c.expect("wait with an unknown flag", syscall4(s::SYS_WAIT, 0, 0, 0x100, 0), Errno::Inval.ret());
    c.expect("msg_send of 0 bytes", syscall4(s::SYS_MSG_SEND, pid(), buf.as_ptr() as u64, 0, 0), Errno::MsgSize.ret());
    c.expect("msg_send longer than MSG_MAX", syscall4(s::SYS_MSG_SEND, pid(), buf.as_ptr() as u64, s::MSG_MAX as u64 + 1, 0), Errno::MsgSize.ret());
    c.expect("handle_close of a handle never opened", syscall(s::SYS_HANDLE_CLOSE, 63, 0), Errno::BadF.ret());
    // To an id the caller holds, so the mode is what is wrong (another id would be refused first, with Perm).
    c.expect("setuid with an unknown mode", syscall(s::SYS_SETUID, 0x55, uid()), Errno::Inval.ret());
    c.expect("setuid to an id the caller does not hold", syscall(s::SYS_SETUID, s::SETUID_EFFECTIVE, 0x7fff_0000), if uid() == 0 { Errno::Inval.ret() } else { Errno::Perm.ret() });
    c.expect("a driver call from a process that has no device", syscall(s::SYS_DEV, buf.as_mut_ptr() as u64, 16), u64::MAX);
    // Sound: what only `soundd` and the reader's voice may do, and how many streams a program can have.
    let sound = |op, a, b| syscall4(s::SYS_SOUND, op, a, b, 0);
    c.expect("sound: the state, asked by a program that is not soundd", sound(s::SOUND_STATE, buf.as_mut_ptr() as u64, 16), Errno::Perm.ret());
    c.expect("sound: the card, started by a program that is not soundd", sound(s::SOUND_CARD, 1, 1), Errno::Perm.ret());
    c.expect("sound: a stream of the reader's voice", sound(s::SOUND_OPEN, soundipc::SPEECH as u64, 0), Errno::Perm.ret());
    c.expect("sound: a stream of an unknown kind", sound(s::SOUND_OPEN, 7, 0), Errno::Inval.ret());
    c.expect("sound: an unknown operation", sound(99, 0, 0), Errno::Inval.ret());
    c.expect("sound: closing a stream that is not there", sound(s::SOUND_CLOSE, 0, 0), Errno::NoEnt.ret());
    let two = [sound::Stream::open(soundipc::PLAIN), sound::Stream::open(soundipc::PLAIN)];
    c.expect("sound: two streams", two.iter().flatten().count() as u64, 2);
    c.expect("sound: a third one", sound(s::SOUND_OPEN, soundipc::PLAIN as u64, 0), Errno::Again.ret());
    drop(two);
    c.expect("sound: another one after they ended", sound::Stream::open(soundipc::PLAIN).is_ok() as u64, 1);
    c.expect("gpu_kick by a program that is no GPU worker", syscall(s::SYS_GPU_KICK, 0, 0), Errno::Perm.ret());
    // A worker for documents: two for one program, and its memory is nobody else's.
    c.expect("helper_open of an unknown kind", syscall(s::SYS_HELPER, 99, 0), Errno::Inval.ret());
    c.expect("helper_open: more memory of no worker", syscall(s::SYS_HELPER, s::HELPER_MORE, 63 | 1 << 32), Errno::Inval.ret());
    let mut two = [pdf::Worker::start(), pdf::Worker::start()];
    c.expect("helper_open: two workers", two.iter().flatten().count() as u64, 2);
    c.expect("helper_open: a third one", syscall(s::SYS_HELPER, s::HELPER_PDF, 0), Errno::Again.ret());
    let mut text = [0u8; pdfipc::TEXT_MAX];
    if let Ok(w) = &mut two[0] {
        let state = |r: Result<(pdfipc::Answer, &str), Errno>| r.map_or(u64::MAX, |r| r.0.state as u64);
        let few = pdfipc::Ask { op: pdfipc::NEW, a: 9, ..Default::default() };
        c.expect("a worker: room for a document", state(w.wait(few, "", &mut text, 20_000)), pdfipc::DONE as u64);
        w.put(0, b"%PDF-1.4\n");
        c.expect("a worker: its bytes", state(w.wait(pdfipc::Ask { op: pdfipc::PART, c: 9, ..Default::default() }, "", &mut text, 20_000)), pdfipc::DONE as u64);
        c.expect("a worker: bytes that were not said", state(w.wait(pdfipc::Ask { op: pdfipc::PART, a: 9, c: 9, ..Default::default() }, "", &mut text, 20_000)), pdfipc::WRONG as u64);
        c.expect("a worker: a document that is none", state(w.wait(pdfipc::Ask { op: pdfipc::OPEN, ..Default::default() }, "", &mut text, 20_000)), pdfipc::DAMAGED as u64);
        c.expect("a worker: an unknown request", state(w.wait(pdfipc::Ask { op: 99, ..Default::default() }, "", &mut text, 20_000)), pdfipc::WRONG as u64);
    }
    drop(two);
    Line::new().s("abiconf: ABI 1.").u(s::ABI_MINOR as u64).s(", ").u(s::TABLE.len() as u64).s(" calls, ").u(unknown)
        .s(" other numbers; ").u(c.passed as u64).s(" checks passed, ").u(c.failed as u64).s(" failed").say();
    if c.failed == 0 { say("abiconf: the kernel conforms to the system-call table\n"); 0 } else { 1 }
}
