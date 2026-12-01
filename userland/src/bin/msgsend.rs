//! Sends "wake" to the process started just before it (pid - 1), then tries to end it.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::Errno;
entry!(main);
fn main() -> i32 {
    let peer = (pid() as u32).wrapping_sub(1);
    match msg_send(peer, b"wake") { Ok(()) => say("msgsend: wake sent\n"), Err(e) => Line::new().s("msgsend: send failed: ").s(e.text()).say() }
    sleep(300);
    match kill(peer) {
        Ok(()) => say("msgsend: peer ended\n"),
        Err(Errno::Srch) => say("msgsend: peer already gone\n"),
        Err(e) => Line::new().s("msgsend: kill failed: ").s(e.text()).say(),
    }
    0
}
