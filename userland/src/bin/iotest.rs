//! The block cache (ABI 1.7 `mem_stat` 23 to 28): a file read a second time comes from memory, and read-ahead has
//! saved device requests across everything read since boot. And a long file held open, read in parts.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
static mut LONG: [u8; NET_CHUNK_MAX + 32] = [0; NET_CHUNK_MAX + 32];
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
/// The text of the answer after `ok`, and where the bytes after it begin; None if it is an error.
fn answer(out: &[u8], n: usize) -> Option<(&str, usize)> {
    let at = out[..n].iter().position(|&b| b == 0)? + 1;
    let at = at + (out.get(at) == Some(&3)) as usize;
    let end = out[at..n].iter().position(|&b| b == b'\n').map_or(n, |e| at + e);
    let line = core::str::from_utf8(&out[at..end]).ok()?;
    Some((line.strip_prefix("ok")?.trim(), (end + 1).min(n)))
}
/// A file written in the longest pieces a request may bring: all of each must arrive.
fn long_pieces(path: &[u8], req: &mut [u8], r: &mut [u8]) {
    const PIECE: usize = NET_CHUNK_MAX;
    let byte = |i: usize| (i * 7 + i / 251) as u8;
    let n = call_text(CALL_OPEN, &[path, b"w"], req, r);
    let mut id = [0u8; 12];
    let mut k = 0;
    if let Some((l, _)) = answer(r, n) { for b in l.split(' ').next().unwrap_or("").bytes().take(12) { id[k] = b; k += 1; } }
    let mut took = k > 0;
    #[allow(static_mut_refs)]
    // SAFETY: the program has one thread, and nothing else uses the buffer.
    let long = unsafe { &mut LONG };
    for p in 0..2 {
        // `<call> 0 <file> 0 <bytes>`
        long[0] = CALL_FWRITE; long[1] = 0; long[2..2 + k].copy_from_slice(&id[..k]); long[2 + k] = 0;
        for i in 0..PIECE { long[3 + k + i] = byte(p * PIECE + i); }
        let n = call(&long[..3 + k + PIECE], r).min(r.len());
        took &= answer(r, n).and_then(|(l, _)| l.parse().ok()) == Some((p + 1) * PIECE);
    }
    ok("16 KiB pieces are taken whole", took);
    let _ = call_text(CALL_CLOSE, &[&id[..k]], req, r);
    let same = core::str::from_utf8(path).ok().and_then(|p| mmap_file(p, 2 * PIECE, false).ok()).is_some_and(|m| {
        // SAFETY: the mapping is `2 * PIECE` bytes if the file is that long; the pages past its end are not there, so its length is asked first.
        let n = call_text(CALL_STAT, &[path], req, r);
        let mut want = *b"size\t00000";
        let (mut v, mut at) = (2 * PIECE, want.len());
        while at > 5 { at -= 1; want[at] = b'0' + (v % 10) as u8; v /= 10; }
        let whole = r[..n].windows(want.len()).any(|w| w == want);
        whole && (0..2 * PIECE).all(|i| unsafe { m.add(i).read_volatile() } == byte(i))
    });
    ok("and are in the file", same);
}
/// A long file opened as a byte stream, and then removed: it is still read, in any part, until it is closed.
fn held(path: &[u8], chunk: &[u8], req: &mut [u8], r: &mut [u8]) {
    for _ in 0..26 { let _ = call_text(0x17, &[path, chunk], req, r); }
    // Each append adds a newline.
    let piece = chunk.len() + 1;
    let size = 43 * piece;
    let n = call_text(CALL_OPEN, &[path, b"r"], req, r);
    let mut id = [0u8; 12];
    let mut k = 0;
    let opened = answer(r, n).is_some_and(|(l, _)| {
        let mut w = l.split(' ');
        for b in w.next().unwrap_or("").bytes().take(12) { id[k] = b; k += 1; }
        w.next().and_then(|s| s.parse().ok()) == Some(size)
    });
    ok("a long file opens", opened);
    let _ = call_text(0x18, &[path], req, r);
    let n = call_text(CALL_STAT, &[path], req, r);
    ok("and is removed", answer(r, n).is_none());
    let mut part = |off: &[u8], at: usize| {
        let n = call_text(CALL_FREAD, &[&id[..k], off, b"500"], req, r);
        answer(r, n).map(|(l, b)| (l == "500" && n == b + 500 && (0..500).all(|i| r[b + i] == chunk.get((at + i) % piece).copied().unwrap_or(b'\n')), l.len()))
    };
    ok("a part from its middle reads", part(b"150000", 150_000).is_some_and(|x| x.0));
    ok("a part from its beginning reads", part(b"0", 0).is_some_and(|x| x.0));
    ok("and its end reads", part(b"300543", size - 500).is_some_and(|x| x.0));
    let _ = call_text(CALL_CLOSE, &[&id[..k]], req, r);
    let n = call_text(CALL_FREAD, &[&id[..k], b"0", b"500"], req, r);
    ok("closed, it is gone", answer(r, n).is_none());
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
    held(&path[..p], &chunk, &mut req, &mut r);
    long_pieces(&path[..p], &mut req, &mut r);
    let _ = call_text(0x18, &[&path[..p]], &mut req, &mut r);
    say("iotest: done\n");
    0
}
