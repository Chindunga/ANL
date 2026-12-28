//! Child for `chantest`: gets its parent's channel end as handle 0, receives a second channel's end through it
//! (capability transfer), answers on both, reports a message-queue wake-up, and ends when the parent closes.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
// No transferred handle: the parent uses this worker for the per-account
// quota regression. Mailbox IPC does not itself allocate a channel.
fn quota_worker() -> i32 {
    let mut msg = [0u8; 16];
    let Ok((parent, 1)) = msg_recv_wait(&mut msg, 10_000) else { return 20 };
    if msg[4] != b'Q' { return 21; }
    let mut made = 0u8;
    for _ in 0..32 {
        match chan_create() {
            Ok(_) => made += 1, // The process's handle table keeps both ends.
            Err(Errno::NoMem) => break,
            Err(_) => return 22,
        }
    }
    if msg_send(parent, &[b'Q', made]).is_err() { return 23; }
    let deadline = uptime_ms() + 60_000;
    loop {
        let left = deadline.saturating_sub(uptime_ms());
        if left == 0 { return 24; }
        match msg_recv_wait(&mut msg, left) {
            Ok((from, 1)) if from == parent && msg[4] == b'R' => return 0,
            Ok(_) => {},
            Err(_) => return 24,
        }
    }
}

fn main() -> i32 {
    if chan_wait(&[0], 0) == Err(Errno::BadF) { return quota_worker(); }
    let mut buf = [0u8; 64];
    let mut hs = [0u32; 4];
    // 1. A message with a handle.
    if chan_wait(&[0], 10_000) != Ok(0) { return 10; }
    let Ok((n, k)) = chan_read(0, &mut buf, &mut hs) else { return 11 };
    if &buf[..n] != b"here is a channel" || k != 1 { return 12; }
    let y = hs[0];
    if chan_write(y, b"pong through the passed end", &[]).is_err() { return 13; }
    if chan_write(0, b"ack", &[]).is_err() { return 14; }
    // 2. One wait across the channel and the message queue: the parent sends a plain message.
    match chan_wait(&[0, WAIT_MAILBOX], 10_000) {
        Ok(1) => { let mut m = [0u8; 16]; let _ = msg_recv(&mut m); let _ = chan_write(0, b"mailbox woke me", &[]); }
        _ => return 15,
    }
    // 3. The parent closes its end: what is queued is still read, then Pipe.
    loop {
        match chan_read(0, &mut buf, &mut hs) {
            Ok(_) => continue,
            Err(Errno::Pipe) => break,
            Err(Errno::Again) => { if chan_wait(&[0], 10_000).is_err() { return 16; } }
            Err(_) => return 17,
        }
    }
    // y stays open: the parent sees Pipe on its end only when this process ends.
    0
}
