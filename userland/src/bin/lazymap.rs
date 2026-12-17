//! Global commit accounting (ABI 1.5): each link of a chain maps the most one process may (4096 pages, 16 MiB)
//! without touching it, then starts the next link. The mappings cost almost no memory, yet the kernel refuses the
//! one that would promise more than the commit limit. The first link reports how far the chain got.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self, Errno};
entry!(main);
fn main() -> i32 {
    // Links after the first are told so by their parent.
    let mut buf = [0u8; 4 + sysabi::MSG_MAX];
    let first = !matches!(msg_recv_wait(&mut buf, 1000), Ok((p, n)) if p as u64 == parent() && &buf[4..4 + n] == b"link");
    let before = mem_stat(sysabi::STAT_USED);
    match mmap_anon(sysabi::MMAP_MAX_PAGES as usize * 4096, true, false) {
        Err(Errno::NoMem) => {
            Line::new().s("lazymap: mapping refused at ").u(mem_stat(sysabi::STAT_COMMITTED)).s(" of ").u(mem_stat(sysabi::STAT_COMMIT_LIMIT)).s(" committed pages").say();
            return 0;
        }
        Err(e) => { Line::new().s("lazymap: map BAD: ").s(e.text()).say(); return -1; }
        Ok(_) => {}
    }
    let links = match spawn("lazymap") {
        Ok(c) => { let _ = msg_send(c, b"link"); wait(c).map(|(_, code)| code).unwrap_or(-1) }
        Err(e) => { Line::new().s("lazymap: spawn BAD: ").s(e.text()).say(); -1 }
    };
    if links < 0 { return -1; }
    if first {
        Line::new().s("lazymap: ").i(links + 1).s(" mappings of 16 MiB were granted, using ").u(mem_stat(sysabi::STAT_USED).saturating_sub(before)).s(" more resident pages").say();
        say("lazymap: done\n");
        return 0;
    }
    (links + 1) as i32
}
