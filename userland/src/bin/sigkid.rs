//! Child for `sigtest`: handles TERM, then waits for a message that never comes;
//! the signal interrupts the wait and it exits with code 7.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self, Errno};
use core::sync::atomic::{AtomicBool, Ordering};
entry!(main);
static GOT: AtomicBool = AtomicBool::new(false);
fn on_term(_: u64) { GOT.store(true, Ordering::SeqCst); }
fn main() -> i32 {
    if on_signal(sysabi::SIGTERM, on_term).is_err() { say("sigkid: sigaction failed\n"); return 1; }
    Line::new().s("sigkid[").u(pid()).s("]: group ").u(pgid()).s(", session ").u(sid()).s(", parent ").u(parent()).say();
    let mut buf = [0u8; 4 + sysabi::MSG_MAX];
    match msg_recv_wait(&mut buf, sysabi::MSG_FOREVER) {
        Err(Errno::Intr) if GOT.load(Ordering::SeqCst) => { say("sigkid: TERM handled, wait interrupted\n"); 7 }
        Err(e) => { Line::new().s("sigkid: wait ended: ").s(e.text()).say(); 1 }
        Ok(_) => { say("sigkid: unexpected message\n"); 1 }
    }
}
