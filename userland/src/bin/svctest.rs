//! Test service for initd's supervision (test images only), one behaviour per first argument:
//! `silent` never answers init's health check, so init ends and restarts it; `limits` checks the limits its
//! unit set before it ran (memory, system-call groups, no raising); `cpu` spins until its CPU limit ends it;
//! `stash` counts its runs in the state it saves with init, and fails until its third run.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::svc;
use aurora_userland::sysabi::Errno;
entry!(main);

fn digits(mut v: u64, out: &mut [u8; 20]) -> &str {
    let mut k = out.len();
    loop { k -= 1; out[k] = b'0' + (v % 10) as u8; v /= 10; if v == 0 { break; } }
    core::str::from_utf8(&out[k..]).unwrap_or("0")
}

/// Serves init's health checks until the process is ended.
fn serve() -> ! {
    let init = parent() as u32;
    let mut b: svc::Buf = [0; 4 + sysabi::MSG_MAX];
    loop {
        if let Ok((from, n)) = msg_recv_wait(&mut b, sysabi::MSG_FOREVER) {
            if from == init { let _ = svc::answer_ping(&b[4..4 + n]); }
        }
    }
}

fn check(ok: bool, what: &str) -> bool {
    Line::new().s("svctest: ").s(what).s(if ok { " ok" } else { " BAD" }).say();
    ok
}

fn main() -> i32 {
    let mut ab = [0u8; 256];
    let block = args_into(&mut ab);
    let mut mode = [0u8; 16];
    let m = arg_block(block).0.next().unwrap_or("");
    let n = m.len().min(mode.len());
    mode[..n].copy_from_slice(&m.as_bytes()[..n]);
    let mode = core::str::from_utf8(&mode[..n]).unwrap_or("");
    let me = pid();
    match mode {
        "silent" => {
            Line::new().s("svctest[").u(me).s("]: silent: reading init's messages, answering none").say();
            let mut b: svc::Buf = [0; 4 + sysabi::MSG_MAX];
            loop { let _ = msg_recv_wait(&mut b, sysabi::MSG_FOREVER); }
        }
        "limits" => {
            // Its unit: memory_mb = 8, calls = console, memory, ipc.
            let mut good = true;
            good &= check(mmap_anon(16 << 20, true, false) == Err(Errno::NoMem), "a 16 MiB mapping past the 8 MiB limit is refused");
            good &= check(mmap_anon(64 << 10, true, false).is_ok(), "a small mapping is allowed");
            good &= check(spawn("hello") == Err(Errno::Perm), "starting a program (calls not kept) is refused");
            good &= check(limit(0, sysabi::LIMIT_MEMORY, 1 << 20) == Err(Errno::Perm) && limit(0, sysabi::LIMIT_MEMORY, 2048) == Ok(2048), "a limit cannot be raised, only kept or lowered");
            let low = limit(0, sysabi::LIMIT_MEMORY, 1536);
            if let Err(e) = low { Line::new().s("svctest: lowering the memory limit failed: ").s(e.text()).say(); }
            good &= check(low == Ok(1536), "a limit can be lowered");
            Line::new().s("svctest[").u(me).s("]: limits ").s(if good { "all held" } else { "BROKEN" }).say();
            serve()
        }
        "cpu" => {
            Line::new().s("svctest[").u(me).s("]: cpu: spinning until the CPU limit ends it").say();
            let mut x = 0u64;
            loop { x = core::hint::black_box(x.wrapping_add(1)); }
        }
        "stash" => {
            let mut runs = 0u64;
            let entries = svc::restore(|k, v| if k == "runs" { runs = v.parse().unwrap_or(0); });
            runs += 1;
            let mut d = [0u8; 20];
            let saved = svc::stash("runs", digits(runs, &mut d));
            Line::new().s("svctest[").u(me).s("]: stash: run ").u(runs).s(" (").u(entries as u64).s(" entry restored from init)").s(if saved { "" } else { ", could not save" }).say();
            if runs < 3 { return 3; }
            serve()
        }
        _ => { Line::new().s("svctest: unknown mode ").s(mode).say(); 2 }
    }
}
