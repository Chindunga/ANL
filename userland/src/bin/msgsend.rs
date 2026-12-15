//! Sends "wake" to the process started just before it, then tries to end it. A short-lived process another
//! program started in between (a timed service, say) may have taken the pid just below; one that has already
//! ended is skipped.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::Errno;
entry!(main);
fn main() -> i32 {
    let me = pid() as u32;
    let mut peer = me.wrapping_sub(1);
    let mut sent = msg_send(peer, b"wake");
    for back in 2..=3 {
        if sent != Err(Errno::Srch) { break; }
        peer = me.wrapping_sub(back);
        sent = msg_send(peer, b"wake");
    }
    match sent { Ok(()) => say("msgsend: wake sent\n"), Err(e) => Line::new().s("msgsend: send failed: ").s(e.text()).say() }
    sleep(300);
    match kill(peer) {
        Ok(()) => say("msgsend: peer ended\n"),
        Err(Errno::Srch) => say("msgsend: peer already gone\n"),
        Err(e) => Line::new().s("msgsend: kill failed: ").s(e.text()).say(),
    }
    0
}
