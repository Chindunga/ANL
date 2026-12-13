//! Maps a file into memory: allowed for the app's own data folder, refused elsewhere, private to the mapper.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
/// Makes one shell call; returns the reply text and the home folder.
fn call_text(id: u8, args: &[&str], out: &mut [u8; 1024]) -> usize {
    let mut req = [0u8; 300];
    let mut n = 0;
    req[n] = id; n += 1;
    for a in args { req[n] = 0; n += 1; for &b in a.as_bytes() { if n < 299 { req[n] = b; n += 1; } } }
    call(&req[..n], out).min(out.len())
}
fn ok(what: &str, good: bool) { Line::new().s("filemap: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn main() -> i32 {
    let mut r = [0u8; 1024];
    let n = call_text(0x12, &[], &mut r);
    let head = core::str::from_utf8(&r[..n]).unwrap_or("");
    let home = head.split('\n').nth(2).unwrap_or("/home");
    let mut h = [0u8; 64];
    let hl = home.len().min(64);
    h[..hl].copy_from_slice(&home.as_bytes()[..hl]);
    let home = core::str::from_utf8(&h[..hl]).unwrap_or("/home");
    // The app's own folder: create it, write a file, map it.
    let mut dir = [0u8; 200];
    let mut d = 0;
    for part in [home, "/Library/Application Support/filemap"] { for &b in part.as_bytes() { dir[d] = b; d += 1; } }
    let dir = core::str::from_utf8(&dir[..d]).unwrap_or("");
    let mut path = [0u8; 220];
    let mut p = 0;
    for part in [dir, "/data.txt"] { for &b in part.as_bytes() { path[p] = b; p += 1; } }
    let path = core::str::from_utf8(&path[..p]).unwrap_or("");
    // Create each level of the container path in turn.
    let mut lvl = [0u8; 200];
    let mut l = 0;
    for part in [home, "/Library", "/Application Support", "/filemap"] {
        for &b in part.as_bytes() { lvl[l] = b; l += 1; }
        let cur = core::str::from_utf8(&lvl[..l]).unwrap_or("");
        let n = call_text(0x15, &[cur], &mut r);
        let at = r[..n].iter().position(|&b| b == 0).map_or(0, |i| i + 1);
        Line::new().s("filemap: make ").s(cur).s(": ").s(core::str::from_utf8(&r[at..n]).unwrap_or("?").lines().next().unwrap_or("done")).say();
    }
    for (what, id, args) in [("file", 0x14, &[path][..]), ("contents", 0x16, &[path, "mapped file contents"][..])] {
        let n = call_text(id, args, &mut r);
        let at = r[..n].iter().position(|&b| b == 0).map_or(0, |i| i + 1);
        let t = core::str::from_utf8(&r[at..n]).unwrap_or("?");
        Line::new().s("filemap: ").s(what).s(": ").s(t.lines().next().unwrap_or("done")).say();
    }
    Line::new().s("filemap: home ").s(home).say();
    match mmap_file(path, 4096, true) {
        Ok(m) => {
            let mut s = [0u8; 20];
            for i in 0..20 { s[i] = unsafe { m.add(i).read() }; }
            ok("own file mapped with its contents", &s == b"mapped file contents");
            unsafe { m.write(b'M'); }
            ok("private write is allowed", unsafe { m.read() } == b'M');
            let mut again = [0u8; 1024];
            let _ = call_text(0x13, &[path], &mut again);
            let txt = core::str::from_utf8(&again).unwrap_or("");
            ok("the file on disk is unchanged", txt.contains("mapped file contents") && !txt.contains("Mapped file"));
            ok("unmapped", munmap(m, 4096).is_ok());
        }
        Err(e) => { Line::new().s("filemap: own file refused: ").s(e.text()).say(); }
    }
    // Write-back (ABI 1.5): the mapping changes the file only when msync writes it.
    match mmap_file_writeback(path, 4096) {
        Ok(m) => {
            unsafe { core::ptr::copy_nonoverlapping(b"MAPPED".as_ptr(), m, 6); }
            let mut before = [0u8; 1024];
            let _ = call_text(0x13, &[path], &mut before);
            ok("write-back mapping leaves the file alone until msync", core::str::from_utf8(&before).unwrap_or("").contains("mapped file contents"));
            match msync(m) { Ok(n) => { Line::new().s("filemap: msync wrote ").u(n).s(" bytes").say(); } Err(e) => { Line::new().s("filemap: msync BAD: ").s(e.text()).say(); } }
            let mut after = [0u8; 1024];
            let _ = call_text(0x13, &[path], &mut after);
            ok("msync wrote the change to the file", core::str::from_utf8(&after).unwrap_or("").contains("MAPPED file contents"));
            ok("unmapped", munmap(m, 4096).is_ok());
            ok("msync after unmap refused", msync(m) == Err(Errno::Inval));
        }
        Err(e) => { Line::new().s("filemap: write-back mapping BAD: ").s(e.text()).say(); }
    }
    if let Ok(a) = mmap_anon(4096, true, false) { ok("msync of anonymous memory refused", msync(a) == Err(Errno::Inval)); }
    ok("write-back needs write access", syscall6(SYS_MMAP, 0, 4096, PROT_READ, MAP_FILE | MAP_WRITEBACK, path.as_ptr() as u64, path.len() as u64) == Errno::Inval.ret());
    ok("write-back outside the app's folder is refused", mmap_file_writeback("/public/welcome.txt", 4096) == Err(Errno::Perm));
    ok("a file outside the app's folder is refused", mmap_file("/public/welcome.txt", 4096, false) == Err(Errno::Perm));
    ok("a relative path is refused", mmap_file("welcome.txt", 4096, false) == Err(Errno::Inval));
    let mut miss = [0u8; 230];
    let mut q = 0;
    for part in [dir, "/missing.txt"] { for &b in part.as_bytes() { miss[q] = b; q += 1; } }
    ok("a missing file is refused", mmap_file(core::str::from_utf8(&miss[..q]).unwrap_or("/x"), 4096, false) == Err(Errno::NoEnt));
    say("filemap: done\n");
    0
}
