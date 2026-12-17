//! Asks for admin rights once. Refused: says so, and checks that asking again is refused without a prompt.
//! Allowed: checks what the rights give and how `setuid` moves between the ids.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::Errno;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("elevkid: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }

/// The account name the system service sees for this process (`me`).
fn me(buf: &mut [u8; 512]) -> &str {
    let n = call(&[0x12], buf).min(buf.len());
    core::str::from_utf8(&buf[..n]).unwrap_or("").split('\n').nth(1).unwrap_or("")
}

fn main() -> i32 {
    let (r, e, _) = ids();
    let mut b = [0u8; 512];
    let user_name = { let m = me(&mut b); let mut a = [0u8; 16]; let n = m.len().min(16); a[..n].copy_from_slice(&m.as_bytes()[..n]); (a, n) };
    let user = core::str::from_utf8(&user_name.0[..user_name.1]).unwrap_or("");
    match elevate("elevkid checks admin rights") {
        Err(err) => {
            Line::new().s("elevkid: refused with errno ").u(err as i32 as u64).say();
            let t0 = uptime_ms();
            ok("asking again is refused without a prompt", elevate("again") == Err(Errno::Perm) && uptime_ms() - t0 < 2000);
            ok("the ids did not change", ids() == (r, e, e));
        }
        Ok(()) => {
            say("elevkid: allowed\n");
            let me_pid = pid() as u32;
            ok("the effective and saved ids are the admin's, the real id stays", ids() == (r, 0, 0) && r == e);
            ok("the system service sees the admin", me(&mut b) == "admin");
            ok("admin rights allow a negative nice value", set_nice(me_pid, -5).is_ok());
            ok("dropping to the real id works", set_effective_uid(r) == Ok(()) && ids() == (r, r, 0));
            ok("the system service sees the user again", me(&mut b) == user);
            ok("without the rights a lower nice value is refused", set_nice(me_pid, -10) == Err(Errno::Perm));
            ok("the rights come back from the saved id", set_effective_uid(0) == Ok(()) && ids() == (r, 0, 0) && me(&mut b) == "admin");
            ok("with them any account can be taken", set_effective_uid(1001) == Ok(()) && me(&mut b) == "bob" && set_effective_uid(0) == Ok(()));
            ok("an unknown account is refused", set_effective_uid(4242) == Err(Errno::Inval));
            ok("setuid gives the rights up for good", setuid(r) == Ok(()) && ids() == (r, r, r) && set_effective_uid(0) == Err(Errno::Perm) && me(&mut b) == user);
        }
    }
    0
}
