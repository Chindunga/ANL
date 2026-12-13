//! Child for `filtertest`: reports through the pipe it was given (handle 0) the filter it inherited and what a
//! socket call returns, then narrows itself to computation in kill mode and makes a forbidden call.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn main() -> i32 {
    let (a, k) = allowed();
    let sock = match sock_listen("filterkid.svc", false) { Err(e) => e as u8, Ok(_) => 0 };
    let mut out = [0u8; 6];
    out[..4].copy_from_slice(&a.to_le_bytes());
    out[4] = k as u8;
    out[5] = sock;
    if stream_write_all(0, &out, 5000).is_err() { return 10; }
    if restrict(PROFILE_COMPUTE, true) != Ok(PROFILE_COMPUTE) { return 11; }
    // Console output is still allowed.
    say("filterkid: computing only now\n");
    // Ends this process with EXIT_SYSCALL_DENIED.
    let _ = chan_create();
    say("filterkid: still running after a forbidden call\n");
    12
}
