//! The block cache (ABI 1.7 `mem_stat` 23 to 28): a file read a second time comes from memory, and read-ahead has
//! saved device requests across everything read since boot.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("iotest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn snap() -> [u64; 6] { let mut v = [0; 6]; for (i, x) in v.iter_mut().enumerate() { *x = mem_stat(STAT_BC_HITS + i as u64); } v }
fn show(what: &str, a: [u64; 6], b: [u64; 6]) {
    Line::new().s("iotest: ").s(what).s(": hits ").u(b[0] - a[0]).s(", misses ").u(b[1] - a[1]).s(", read ahead ").u(b[2] - a[2])
        .s(", read ahead used ").u(b[3] - a[3]).s(", device requests ").u(b[5] - a[5]).s(", cached ").u(b[4]).s(" blocks").say();
}
/// One call to the system service with text arguments; returns the reply length.
fn call_text(id: u8, args: &[&[u8]], req: &mut [u8], out: &mut [u8]) -> usize {
    let mut n = 0;
    req[n] = id; n += 1;
    for a in args { req[n] = 0; n += 1; req[n..n + a.len()].copy_from_slice(a); n += a.len(); }
    call(&req[..n], out).min(out.len())
}
fn main() -> i32 {
    let mut req = [0u8; 8192];
    let mut r = [0u8; 1024];
    let n = call_text(0x12, &[], &mut req, &mut r);
    let head = core::str::from_utf8(&r[..n]).unwrap_or("");
    let mut home = [0u8; 64];
    let h = head.split('\n').nth(2).unwrap_or("/home").as_bytes();
    let hl = h.len().min(64);
    home[..hl].copy_from_slice(&h[..hl]);
    let mut path = [0u8; 160];
    let mut p = 0;
    for part in [&home[..hl], b"/Library", b"/Application Support", b"/iotest"] {
        path[p..p + part.len()].copy_from_slice(part); p += part.len();
        let _ = call_text(0x15, &[&path[..p]], &mut req, &mut r);
    }
    for part in [b"/data.txt".as_slice()] { path[p..p + part.len()].copy_from_slice(part); p += part.len(); }
    let path_s = core::str::from_utf8(&path[..p]).unwrap_or("");
    // About 120 KiB in 7 KiB appends.
    let mut chunk = [0u8; 7000];
    for (i, x) in chunk.iter_mut().enumerate() { *x = b'a' + (i % 26) as u8; }
    let _ = call_text(0x14, &[&path[..p]], &mut req, &mut r);
    for _ in 0..17 { let _ = call_text(0x17, &[&path[..p], &chunk], &mut req, &mut r); }
    let read = || match mmap_file(path_s, 4096, false) {
        Ok(m) => { let first = unsafe { m.read() }; let _ = munmap(m, 4096); first == b'a' }
        Err(e) => { Line::new().s("iotest: mapping: ").s(e.text()).say(); false }
    };
    let a = snap();
    let first = read();
    let b = snap();
    let second = read();
    let c = snap();
    show("first read", a, b);
    show("second read", b, c);
    show("since boot", [0; 6], c);
    ok("the file reads twice", first && second);
    ok("the cache holds blocks", c[4] > 0);
    ok("the second read came from memory", c[1] == b[1] && c[5] == b[5] && c[0] - b[0] >= 29);
    ok("read-ahead was used since boot", c[3] > 0);
    ok("device requests since boot are fewer than the blocks they brought", c[5] < c[1] + c[2]);
    say("iotest: done\n");
    0
}
