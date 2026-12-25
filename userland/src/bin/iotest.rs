//! The block cache (ABI 1.7 `mem_stat` 23 to 28): a file read a second time comes from memory, and read-ahead has
//! saved device requests across everything read since boot. And a long file held open or mapped, read in parts.
//! `iotest shredded`: waits for its file to be shredded and then touches a page of it that is mapped: it must be ended.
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
/// The bytes of the long file: `LONG_PIECES` times `chunk`, each followed by the newline an append adds.
const LONG_PIECES: usize = 43;
fn long_byte(chunk: &[u8], i: usize) -> u8 { chunk.get(i % (chunk.len() + 1)).copied().unwrap_or(b'\n') }
/// A mapping of the long file, read by the page.
struct Map { m: *mut u8, size: usize }
impl Map {
    fn new(path: &[u8], size: usize, write: bool) -> Option<Map> { mmap_file(core::str::from_utf8(path).ok()?, size, write).ok().map(|m| Map { m, size }) }
    fn at(&self, i: usize) -> u8 {
        assert!(i < self.size.div_ceil(4096) * 4096);
        // SAFETY: inside the mapping, which stays until it is dropped (the holes are not asked for).
        unsafe { self.m.add(i).read_volatile() }
    }
    fn put(&self, i: usize, b: u8) {
        assert!(i < self.size);
        // SAFETY: as above, and made writable by the caller.
        unsafe { self.m.add(i).write_volatile(b) }
    }
    fn pages(&self, from: usize) -> *mut u8 { self.m.wrapping_add(from * 4096) }
    fn same(&self, chunk: &[u8], from: usize, to: usize) -> bool { (from..to).all(|i| self.at(i) == long_byte(chunk, i)) }
}
/// Mappings of the long file: pages come when they are touched, and what a program writes is its own.
fn mapped(path: &[u8], chunk: &[u8]) -> Option<Map> {
    let size = LONG_PIECES * (chunk.len() + 1);
    let used = mem_stat(STAT_USED);
    let m = Map::new(path, size, false);
    let grew = mem_stat(STAT_USED).saturating_sub(used);
    ok("a long file maps without its pages", m.is_some() && grew < 40);
    let (m, w) = (m?, Map::new(path, size, true)?);
    ok("its pages come in any order", m.same(chunk, size - 700, size) && m.same(chunk, 150_000, 160_000) && m.same(chunk, 0, 5000) && m.at(size) == 0 && m.same(chunk, 0, size));
    w.put(100, b'#');
    w.put(200_000, b'#');
    ok("what is written stays the program's own", w.at(100) == b'#' && w.at(200_000) == b'#' && w.same(chunk, 101, 200_000) && w.same(chunk, 200_001, size) && m.same(chunk, 0, size));
    let swapped = mem_stat(STAT_SWAPPED);
    let out = pageout(m.m, size).unwrap_or(0);
    ok("pages that are in the file need no swap", out >= 70 && mem_stat(STAT_SWAPPED) == swapped);
    let out = pageout(w.m, size).unwrap_or(0);
    ok("changed pages come back from the swap", out >= 70 && w.at(100) == b'#' && w.at(200_000) == b'#' && w.same(chunk, 101, 200_000) && w.same(chunk, 200_001, size));
    let made = mprotect(m.pages(3), 4096, true).is_ok();
    m.put(3 * 4096, b'!');
    let back = mprotect(m.pages(3), 4096, false).is_ok();
    let _ = pageout_force(m.m, size);
    ok("a page made writable later is not lost", made && back && m.at(3 * 4096) == b'!' && m.same(chunk, 3 * 4096 + 1, size));
    let _ = munmap(m.m, size);
    let _ = munmap(w.m, size);
    let m = Map::new(path, size, false)?;
    let hole = munmap(m.pages(20), 10 * 4096).is_ok();
    ok("with a hole in it the rest reads", hole && m.same(chunk, 30 * 4096, 40 * 4096) && m.same(chunk, 19 * 4096, 20 * 4096));
    Some(m)
}
/// A long file opened as a byte stream, and then removed: it is still read, in any part, until it is closed.
fn held(path: &[u8], chunk: &[u8], req: &mut [u8], r: &mut [u8]) {
    for _ in LONG_PIECES - 26..LONG_PIECES { let _ = call_text(0x17, &[path, chunk], req, r); }
    let size = LONG_PIECES * (chunk.len() + 1);
    let map = mapped(path, chunk);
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
        answer(r, n).map(|(l, b)| (l == "500" && n == b + 500 && (0..500).all(|i| r[b + i] == long_byte(chunk, at + i)), l.len()))
    };
    ok("a part from its middle reads", part(b"150000", 150_000).is_some_and(|x| x.0));
    ok("a part from its beginning reads", part(b"0", 0).is_some_and(|x| x.0));
    ok("and its end reads", part(b"300543", size - 500).is_some_and(|x| x.0));
    let _ = call_text(CALL_CLOSE, &[&id[..k]], req, r);
    let n = call_text(CALL_FREAD, &[&id[..k], b"0", b"500"], req, r);
    ok("closed, it is gone", answer(r, n).is_none());
    // Pages 60 and on were not touched before.
    ok("mapped, it is still there", map.as_ref().is_some_and(|m| m.same(chunk, 60 * 4096, size)));
    if let Some(m) = map { let _ = munmap(m.m, 20 * 4096); let _ = munmap(m.pages(30), 44 * 4096); }
}
/// Touches a page that cannot be read any more. Does not come back from that.
fn shredded(path: &[u8], chunk: &[u8], req: &mut [u8], r: &mut [u8]) {
    for _ in 0..LONG_PIECES { let _ = call_text(0x17, &[path, chunk], req, r); }
    let size = LONG_PIECES * (chunk.len() + 1);
    let Some(m) = Map::new(path, size, false) else { ok("the file to be shredded maps", false); return };
    Line::new().s("iotest: mapped, its first byte is ").u(m.at(0) as u64).s("; shred it now").say();
    for _ in 0..300 {
        let n = call_text(CALL_STAT, &[path], req, r);
        if answer(r, n).is_none() { break; }
        sleep(100);
    }
    m.at(60 * 4096);
    ok("a page of a shredded file ends the program", false);
}
fn main() -> i32 {
    let mut ab = [0u8; 32];
    let shred = arg_block(args_into(&mut ab)).0.next() == Some("shredded");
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
    if shred { shredded(&path[..p], &chunk, &mut req, &mut r); return 1; }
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
