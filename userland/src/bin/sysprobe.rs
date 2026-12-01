//! Exercises the ABI 1.1 calls and reports each result on the console.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::Errno;
entry!(main);
fn main() -> i32 {
    let me = pid();
    Line::new().s("sysprobe[").u(me).s("]: uid ").u(uid()).s(", unix time ").u(unix_time()).say();
    // Anonymous memory: grow, write across two pages, read back.
    match mem_grow(2) {
        Ok(p) => {
            unsafe { p.write(0xA5); p.add(4096).write(0x5A); }
            let ok = unsafe { p.read() == 0xA5 && p.add(4096).read() == 0x5A && p.add(100).read() == 0 };
            let (heap, all) = mem_info();
            Line::new().s("sysprobe[").u(me).s("]: mem_grow ").s(if ok { "ok" } else { "bad" }).s(", anonymous pages ").u(heap).s(", mapped ").u(all).say();
        }
        Err(e) => Line::new().s("sysprobe[").u(me).s("]: mem_grow failed: ").s(e.text()).say(),
    }
    match mem_grow(100_000) { Err(Errno::NoMem) => say("sysprobe: oversized grow refused\n"), _ => say("sysprobe: oversized grow ACCEPTED\n") }
    // Messages to ourselves: order, sender, and queue limits.
    let mut got = 0;
    for i in 0..sysabi::MSG_DEPTH as u8 { if msg_send(me as u32, &[b'm', b'0' + i]).is_ok() { got += 1; } }
    Line::new().s("sysprobe[").u(me).s("]: queued ").u(got).say();
    match msg_send(me as u32, b"overflow") { Err(Errno::Again) => say("sysprobe: full queue refused\n"), _ => say("sysprobe: full queue ACCEPTED\n") }
    let mut buf = [0u8; 128];
    if let Ok((from, n)) = msg_recv(&mut buf[..]) {
        Line::new().s("sysprobe[").u(me).s("]: first message from ").u(from as u64).s(" is ").s(core::str::from_utf8(&buf[4..4 + n]).unwrap_or("?")).say();
    }
    match msg_send(9999, b"x") { Err(Errno::Srch) => say("sysprobe: unknown process refused\n"), _ => say("sysprobe: unknown process ACCEPTED\n") }
    let mut small = [0u8; 4];
    match msg_recv(&mut small[..]) { Err(Errno::MsgSize) => say("sysprobe: short buffer refused\n"), _ => say("sysprobe: short buffer ACCEPTED\n") }
    // ABI 1.2: shrink, random bytes, and a bounded wait on an empty queue.
    let (before, _) = mem_info();
    match mem_shrink(1) { Ok(()) => { let (after, _) = mem_info(); Line::new().s("sysprobe[").u(me).s("]: mem_shrink ok, anonymous pages ").u(before).s(" to ").u(after).say(); } Err(e) => Line::new().s("sysprobe: mem_shrink failed: ").s(e.text()).say() }
    match mem_shrink(500) { Err(Errno::Inval) => say("sysprobe: oversized shrink refused\n"), _ => say("sysprobe: oversized shrink ACCEPTED\n") }
    let (mut a, mut b) = ([0u8; 32], [0u8; 32]);
    match (random(&mut a), random(&mut b)) {
        (Ok(()), Ok(())) => say(if a != b && a != [0u8; 32] { "sysprobe: random ok\n" } else { "sysprobe: random BAD\n" }),
        (Err(e), _) | (_, Err(e)) => Line::new().s("sysprobe: random unavailable: ").s(e.text()).say(),
    }
    while msg_recv(&mut buf[..]).is_ok() {}
    let t0 = uptime_ms();
    match msg_recv_wait(&mut buf[..], 300) { Err(Errno::Again) if uptime_ms() - t0 >= 250 => say("sysprobe: wait timed out\n"), _ => say("sysprobe: wait BAD\n") }
    match kill(0) { Err(Errno::Perm) => say("sysprobe: kernel protected\n"), _ => say("sysprobe: kernel kill ACCEPTED\n") }
    say("sysprobe: done\n");
    0
}
