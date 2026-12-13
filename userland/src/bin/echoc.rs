//! echoc - a demo client for initd: asks init for the "echo" endpoint, then
//! talks to the service it was introduced to. Exits 0 on an answer.
#![no_std]
#![no_main]
use aurora_userland::*;
use initcore::aurora::{parse_reply, Reply};
heap!(16 * 1024);
entry!(main);
fn main() -> i32 {
    heap_init();
    let (me, init) = (pid(), parent() as u32);
    let mut buf = [0u8; 4 + sysabi::MSG_MAX];
    if msg_send(init, b"connect echo").is_err() { say("echoc: could not reach init\n"); return 1; }
    let owner = loop {
        let Ok((from, n)) = msg_recv_wait(&mut buf, 5000) else { Line::new().s("echoc[").u(me).s("]: no answer from init").say(); return 1 };
        if from != init { continue; }
        match parse_reply(&buf[4..4 + n]) {
            Some(Reply::Granted { owner, .. }) => break owner,
            Some(Reply::Refused { reason, .. }) => { Line::new().s("echoc[").u(me).s("]: refused: ").s(reason).say(); return 1; }
            _ => continue,
        }
    };
    Line::new().s("echoc[").u(me).s("]: granted echo, served by pid ").u(owner as u64).say();
    if msg_send(owner, b"hello").is_err() { say("echoc: send failed\n"); return 1; }
    match msg_recv_wait(&mut buf, 5000) {
        Ok((from, n)) if from == owner => {
            Line::new().s("echoc[").u(me).s("]: reply \"").s(core::str::from_utf8(&buf[4..4 + n]).unwrap_or("?")).s("\"").say();
            0
        }
        _ => { Line::new().s("echoc[").u(me).s("]: no reply").say(); 1 }
    }
}
