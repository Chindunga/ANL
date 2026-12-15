//! Commit policy (ABI 1.13). As a user: the policy reads heuristic at 300% and only the admin may change it. As the
//! admin: strict mode lowers the limit to the budget plus swap, a higher ratio raises it, "always" removes it, bad
//! values are refused, and the default comes back.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self, Errno};
entry!(main);
fn limit() -> u64 { mem_stat(sysabi::STAT_COMMIT_LIMIT) }
fn main() -> i32 {
    let q = overcommit(sysabi::OVERCOMMIT_QUERY, 0);
    let l0 = limit();
    match q { Ok((m, r)) => { Line::new().s("vmpolicy: mode ").u(m).s(", ratio ").u(r).s("%, limit ").u(l0).s(" pages").say(); } Err(e) => { Line::new().s("vmpolicy: query BAD: ").s(e.text()).say(); } }
    if uid() != 0 {
        match overcommit(sysabi::OVERCOMMIT_ALWAYS, 0) { Err(Errno::Perm) => say("vmpolicy: changing the policy needs the admin\n"), _ => say("vmpolicy: user change BAD\n") }
        say("vmpolicy: done\n");
        return 0;
    }
    let budget = mem_stat(sysabi::STAT_BUDGET);
    let _ = overcommit(sysabi::OVERCOMMIT_STRICT, 0);
    let strict = limit();
    let swap = strict.saturating_sub(budget);
    let ok_strict = strict < l0 && strict >= budget && l0 == budget * 3 + swap;
    let _ = overcommit(sysabi::OVERCOMMIT_HEURISTIC, 500);
    let high = limit();
    let _ = overcommit(sysabi::OVERCOMMIT_ALWAYS, 0);
    let always = limit();
    Line::new().s("vmpolicy: strict ").u(strict).s(", heuristic 500% ").u(high).s(", always ").s(if always == u64::MAX { "unlimited" } else { "LIMITED" }).say();
    say(if ok_strict && high == budget * 5 + swap && always == u64::MAX { "vmpolicy: limits follow the policy\n" } else { "vmpolicy: limits BAD\n" });
    let bad = matches!(overcommit(3, 0), Err(Errno::Inval)) && matches!(overcommit(sysabi::OVERCOMMIT_HEURISTIC, 50), Err(Errno::Inval))
        && matches!(overcommit(sysabi::OVERCOMMIT_HEURISTIC, 1001), Err(Errno::Inval));
    say(if bad { "vmpolicy: bad modes and ratios refused\n" } else { "vmpolicy: validation BAD\n" });
    let back = overcommit(sysabi::OVERCOMMIT_HEURISTIC, sysabi::OVERCOMMIT_RATIO_DEFAULT);
    say(if back == Ok((sysabi::OVERCOMMIT_ALWAYS, 500)) && limit() == l0 { "vmpolicy: default restored\n" } else { "vmpolicy: restore BAD\n" });
    say("vmpolicy: done\n");
    0
}
