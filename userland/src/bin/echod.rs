//! echod - a demo service for initd: owns the "echo" endpoint, reports ready,
//! and answers only the clients init has introduced to it.
#![no_std]
#![no_main]
use aurora_userland::*;
use initcore::aurora::{parse_reply, Reply};
heap!(16 * 1024);
entry!(main);
fn main() -> i32 {
    heap_init();
    let (me, init) = (pid(), parent() as u32);
    let mut admitted = [0u32; 8];
    let mut next = 0;
    // Pretend to prepare, then tell init we are up.
    sleep(200);
    if msg_send(init, b"ready").is_err() { say("echod: could not reach init\n"); return 1; }
    Line::new().s("echod[").u(me).s("]: ready").say();
    let mut buf = [0u8; 4 + sysabi::MSG_MAX];
    loop {
        let Ok((from, n)) = msg_recv_wait(&mut buf, sysabi::MSG_FOREVER) else { continue };
        let msg = &buf[4..4 + n];
        if from == init {
            if let Some(Reply::Client { endpoint: "echo", client }) = parse_reply(msg) {
                admitted[next % admitted.len()] = client;
                next += 1;
                Line::new().s("echod: init admitted pid ").u(client as u64).say();
            }
        } else if from != 0 && admitted.contains(&from) {
            let mut out = [0u8; sysabi::MSG_MAX];
            let reply = b"echo: ";
            let k = (reply.len() + n).min(out.len());
            out[..reply.len()].copy_from_slice(reply);
            out[reply.len()..k].copy_from_slice(&msg[..k - reply.len()]);
            let _ = msg_send(from, &out[..k]);
        } else {
            Line::new().s("echod: ignored pid ").u(from as u64).s(" (not admitted by init)").say();
        }
    }
}
