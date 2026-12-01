//! Blocks in msg_recv until another process sends it a message.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
fn main() -> i32 {
    let me = pid();
    Line::new().s("msgwait[").u(me).s("]: waiting for a message").say();
    let mut buf = [0u8; 128];
    match msg_recv_wait(&mut buf[..], sysabi::MSG_FOREVER) {
        Ok((from, n)) => { Line::new().s("msgwait[").u(me).s("]: woke with ").s(core::str::from_utf8(&buf[4..4 + n]).unwrap_or("?")).s(" from pid ").u(from as u64).say(); 0 }
        Err(e) => { Line::new().s("msgwait: failed: ").s(e.text()).say(); 1 }
    }
}
