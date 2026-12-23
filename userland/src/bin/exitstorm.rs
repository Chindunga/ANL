//! Process exit in the middle of IPC, pipe I/O, shared memory and memory growth (roadmap §6.2: audit process exit
//! during IPC, I/O and shared-memory operations).
//!
//! `exitstorm` starts children (itself, with a mode argument) that each get into one operation and stay there:
//! a channel with queued bytes and a blocked read, a pipe written until it blocks, a shared object being written,
//! anonymous memory being grown. It ends each child at a random moment, collects it, and after every round
//! compares the system's user pages, shared pages and free kernel heap with the numbers before the storm.
//! Anything that did not come back is a leak in the exit path.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);

const MODES: [&str; 4] = ["ipc", "pipe", "shm", "grow"];
const ROUNDS: u32 = 12;

fn kid(mode: &str) -> i32 {
    match mode {
        "ipc" => {
            // Queue bytes on one end, then block reading the other: the channel dies with bytes charged to us.
            let Ok((a, b)) = chan_create() else { return 1 };
            let Ok((c, _d)) = chan_create() else { return 1 };
            let msg = [7u8; 2048];
            for _ in 0..64 { if chan_write(a, &msg, &[]).is_err() { break; } }
            // A handle in flight: send `b` along a message that nobody reads.
            let _ = chan_write(c, b"handle", &[b]);
            let mut buf = [0u8; 64];
            let mut hs = [0u32; 2];
            loop { let _ = chan_wait(&[a], 10_000); let _ = chan_read(a, &mut buf, &mut hs); }
        }
        "pipe" => {
            let Ok((_r, w)) = pipe() else { return 1 };
            let block = [1u8; 4096];
            // Blocks inside the write once the pipe is full: nobody reads.
            loop { let _ = stream_write_all(w, &block, 10_000); }
        }
        "shm" => {
            let mut name = [0u8; 16];
            let n = { let mut l = Line::new(); l.s("storm").u(pid() as u64); let b = l.bytes(); name[..b.len()].copy_from_slice(b); b.len() };
            let name = core::str::from_utf8(&name[..n]).unwrap_or("storm");
            let Ok(id) = shm_open(name, 8, SHM_CREATE) else { return 1 };
            let Ok(p) = mmap_shm(id, 8, true, false) else { return 1 };
            let mut i = 0usize;
            loop { unsafe { p.add(i % (8 * 4096)).write_volatile(i as u8) }; i = i.wrapping_add(4093); }
        }
        _ => {
            loop {
                match mmap_anon(64 * 1024, true, true) { Ok(p) => unsafe { p.write_volatile(1) }, Err(_) => yield_now() }
            }
        }
    }
}

/// One storm: ROUNDS rounds of every mode, each child ended somewhere in its operation. Returns how many ended
/// (0: a spawn or wait failed).
fn storm() -> u32 {
    let mut ended = 0u32;
    let mut rnd = [0u8; 64];
    for round in 0..ROUNDS {
        let _ = random(&mut rnd);
        for (i, mode) in MODES.iter().enumerate() {
            let mut arg = [0u8; 16];
            let mut w = 0;
            for c in b"kid\0" { arg[w] = *c; w += 1; }
            for c in mode.as_bytes() { arg[w] = *c; w += 1; }
            arg[w] = 0; w += 1;
            let Ok(p) = spawn_with_args("exitstorm", &arg[..w]) else { Line::new().s("exitstorm: spawn failed").say(); return 0 };
            // End it somewhere between 0 and 63 ms into its operation.
            sleep((rnd[(round as usize * 4 + i) % 64] & 63) as u64);
            let _ = kill(p);
            match wait(p) { Ok(_) => ended += 1, Err(e) => { Line::new().s("exitstorm: wait failed: ").s(e.text()).say(); return 0; } }
            if *mode == "shm" {
                let mut l = Line::new(); l.s("storm").u(p as u64);
                let name = core::str::from_utf8(l.bytes()).unwrap_or("");
                let _ = shm_unlink(name);
            }
        }
    }
    ended
}

fn main() -> i32 {
    let mut buf = [0u8; 64];
    let block = args_into(&mut buf);
    let mut a = arg_block(block).0;
    if let Some("kid") = a.next() { return kid(a.next().unwrap_or("grow")); }

    let snap = || (mem_stat(STAT_USED), mem_stat(STAT_SHM_PAGES), mem_stat(STAT_HEAP_FREE));
    // Settle once so that the first round's one-time allocations (the program's own pages) are counted in.
    let before = snap();
    Line::new().s("exitstorm: before: ").u(before.0).s(" user pages, ").u(before.1).s(" shared pages, ").u(before.2).s(" free heap pages").say();
    let ended = storm();
    if ended == 0 { return 1; }
    // Freed pages can trail the last exit by a pass of the kernel task.
    let settle = |before: (u64, u64, u64)| {
        let mut after = snap();
        for _ in 0..20 { if after.0 <= before.0 + 8 && after.1 <= before.1 && after.2 + 8 >= before.2 { break; } sleep(50); after = snap(); }
        after
    };
    let mut after = settle(before);
    Line::new().s("exitstorm: after ").u(ended as u64).s(" exits: ").u(after.0).s(" user pages, ").u(after.1).s(" shared pages, ").u(after.2).s(" free heap pages").say();
    if after.2 + 8 < before.2 {
        // Kernel heap short: other programs (logd, the block cache) use the heap too. A second storm tells a leak
        // in the exit path, which loses about as much again, from use elsewhere, which does not grow with it.
        let first = before.2 - after.2;
        if storm() == 0 { return 1; }
        let again = settle(after);
        let more = after.2.saturating_sub(again.2);
        Line::new().s("exitstorm: heap ").u(first).s(" pages short; a second storm lost ").u(more).s(" more").say();
        if more * 2 < first { after.2 = before.2; }
    }
    let mut bad = 0;
    if after.0 > before.0 + 8 { bad += 1; Line::new().s("exitstorm: BAD ").u(after.0 - before.0).s(" user pages did not come back").say(); }
    if after.1 > before.1 { bad += 1; Line::new().s("exitstorm: BAD ").u(after.1 - before.1).s(" shared pages did not come back").say(); }
    if after.2 + 8 < before.2 { bad += 1; Line::new().s("exitstorm: BAD ").u(before.2 - after.2).s(" kernel heap pages did not come back").say(); }
    Line::new().s("exitstorm: done, ").u(ended as u64).s(" children ended mid-operation, ").u(bad).s(" leaks").say();
    if bad == 0 { 0 } else { 1 }
}
