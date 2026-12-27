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
/// Writes (`PUT`) or appends (`ADD`) `len` bytes of `fill` to `path`, in one call of up to 8 KiB.
fn call_fill(id: u8, path: &str, fill: u8, len: usize) -> bool {
    let mut req = [0u8; 8192];
    let mut n = 0;
    req[n] = id; n += 1;
    req[n] = 0; n += 1;
    for &b in path.as_bytes() { req[n] = b; n += 1; }
    req[n] = 0; n += 1;
    let len = len.min(req.len() - n);
    for b in &mut req[n..n + len] { *b = fill; }
    n += len;
    let mut out = [0u8; 256];
    call(&req[..n], &mut out) > 0
}
fn ok(what: &str, good: bool) { Line::new().s("filemap: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn main() -> i32 {
    // Started by another filemap to check a shared mapping (the parent sends "share" right after spawning it).
    let mut mb = [0u8; 16];
    let kid = matches!(msg_recv_wait(&mut mb, 300), Ok((_, 5)) if &mb[4..9] == b"share");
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
    if kid {
        // Read what the parent wrote into its shared mapping, then answer through the same pages.
        let Ok(m) = mmap_file_shared(path, 4096, true, false) else { return 3 };
        let saw = (0..6).all(|i| unsafe { m.add(i).read() } == b"SHARED"[i]);
        if saw { unsafe { core::ptr::copy_nonoverlapping(b"kid was here".as_ptr(), m.add(64), 12); } }
        let _ = munmap(m, 4096);
        return if saw { 0 } else { 4 };
    }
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
    // Shared mapping (ABI 1.5 MAP_SHARED): a second process of the same user sees the same pages.
    match mmap_file_shared(path, 4096, true, true) {
        Ok(m) => {
            let first = (0..6).all(|i| unsafe { m.add(i).read() } == b"MAPPED"[i]);
            ok("shared mapping starts with the file's contents", first);
            unsafe { core::ptr::copy_nonoverlapping(b"SHARED".as_ptr(), m, 6); }
            let code = match spawn("filemap") { Ok(c) => { let _ = msg_send(c, b"share"); wait(c).map(|r| r.1).unwrap_or(-1) } Err(_) => -1 };
            Line::new().s("filemap: the second process ended with code ").i(code).say();
            ok("a second process sees the write through its own mapping", code == 0);
            let reply = (0..12).all(|i| unsafe { m.add(64 + i).read() } == b"kid was here"[i]);
            ok("its write is seen here without msync", reply);
            // Page cache: `read` goes through the mapped pages, and `put` changes them.
            let mut before = [0u8; 1024];
            let _ = call_text(0x13, &[path], &mut before);
            ok("a read sees the shared pages before msync", core::str::from_utf8(&before).unwrap_or("").contains("SHARED file contents"));
            ok("msync of the shared mapping", msync(m).is_ok());
            let mut after = [0u8; 1024];
            let _ = call_text(0x13, &[path], &mut after);
            ok("msync wrote the shared pages to the file", core::str::from_utf8(&after).unwrap_or("").contains("SHARED file contents"));
            let _ = call_text(0x16, &[path, "put through the cache"], &mut after);
            let put = b"put through the cache";
            ok("a put is seen in the mapping at once", (0..put.len()).all(|i| unsafe { m.add(i).read() } == put[i]));
            // The last writable mapping goes: the kernel writes the pages back without msync.
            unsafe { core::ptr::copy_nonoverlapping(b"UNMAPPED".as_ptr(), m, 8); }
            ok("unmapped", munmap(m, 4096).is_ok());
            sleep(300);
            let mut back = [0u8; 1024];
            let _ = call_text(0x13, &[path], &mut back);
            ok("unmapping wrote the pages back", core::str::from_utf8(&back).unwrap_or("").contains("UNMAPPEDugh the cache"));
            // The last mapping is gone, so the cached copy is gone too: a new mapping reads the file again.
            if let Ok(m2) = mmap_file_shared(path, 4096, false, false) {
                ok("a new shared mapping reads the file again", (0..8).all(|i| unsafe { m2.add(i).read() } == b"UNMAPPED"[i]) && unsafe { m2.add(64).read() } != b'k');
                // It was opened for reading only: it cannot be made writable afterwards.
                let raised = mprotect(m2, 4096, true);
                ok("a read-only shared mapping cannot be made writable", raised == Err(Errno::Acces));
                if raised.is_ok() {
                    unsafe { m2.write_volatile(b'!'); }
                    let n = call_text(0x13, &[path], &mut back);
                    ok("the file is safe from a mapping made for reading", !core::str::from_utf8(&back[..n]).unwrap_or("").contains("!NMAPPED"));
                }
                ok("protecting it read-only again is allowed", mprotect(m2, 4096, false).is_ok());
                let _ = munmap(m2, 4096);
            }
            // A writable mapping that is only read is not written back (the kernel logs that it skipped it).
            if let Ok(m3) = mmap_file_shared(path, 4096, true, true) {
                let first = unsafe { m3.read_volatile() };
                let _ = munmap(m3, 4096);
                ok("a writable mapping that was only read", first == b'U');
            }
        }
        Err(e) => { Line::new().s("filemap: shared mapping BAD: ").s(e.text()).say(); }
    }
    // A path is not an identity: explicit private and shared msync cannot write a replacement file.
    let mut stale = [0u8; 230];
    let mut sn = 0;
    for part in [dir, "/stale.txt"] { for &b in part.as_bytes() { stale[sn] = b; sn += 1; } }
    let stale = core::str::from_utf8(&stale[..sn]).unwrap_or("/x");
    for shared in [false, true] {
        let _ = call_text(0x16, &[stale, "original contents"], &mut r);
        let mapped = if shared { mmap_file_shared(stale, 4096, true, true) } else { mmap_file_writeback(stale, 4096) };
        let what = if shared { "stale shared msync cannot replace a new file" } else { "stale private msync cannot replace a new file" };
        if let Ok(m) = mapped {
            unsafe { m.write_volatile(b'!'); }
            let _ = call_text(0x18, &[stale], &mut r);
            let _ = call_text(0x16, &[stale, "replacement contents"], &mut r);
            let refused = msync(m) == Err(Errno::NoEnt);
            let unmapped = munmap(m, 4096).is_ok();
            sleep(300);
            let n = call_text(0x13, &[stale], &mut r);
            let new = core::str::from_utf8(&r[..n]).unwrap_or("");
            ok(what, refused && unmapped && new.contains("replacement contents") && !new.contains("!riginal"));
        } else { ok(what, false); }
        let _ = call_text(0x18, &[stale], &mut r);
    }
    ok("MAP_SHARED needs MAP_FILE", syscall6(SYS_MMAP, 0, 4096, PROT_READ, MAP_SHARED, 0, 0) == Errno::Inval.ret());
    if let Ok(a) = mmap_anon(4096, true, false) { ok("msync of anonymous memory refused", msync(a) == Err(Errno::Inval)); }
    ok("write-back needs write access", syscall6(SYS_MMAP, 0, 4096, PROT_READ, MAP_FILE | MAP_WRITEBACK, path.as_ptr() as u64, path.len() as u64) == Errno::Inval.ret());
    ok("write-back outside the app's folder is refused", mmap_file_writeback("/public/welcome.txt", 4096) == Err(Errno::Perm));
    ok("a file outside the app's folder is refused", mmap_file("/public/welcome.txt", 4096, false) == Err(Errno::Perm));
    ok("a relative path is refused", mmap_file("welcome.txt", 4096, false) == Err(Errno::Inval));
    let mut miss = [0u8; 230];
    let mut q = 0;
    for part in [dir, "/missing.txt"] { for &b in part.as_bytes() { miss[q] = b; q += 1; } }
    // ABI 1.13: files up to 1024 pages (4 MiB) map; this one is 300 KiB, past the old limit of 64 pages.
    let mut big = [0u8; 230];
    let mut q = 0;
    for part in [dir, "/big.dat"] { for &b in part.as_bytes() { big[q] = b; q += 1; } }
    let big = core::str::from_utf8(&big[..q]).unwrap_or("/x");
    let mut made = call_fill(0x16, big, b'a', 7500);
    for k in 1..41 { made &= call_fill(0x17, big, b'a' + (k % 26) as u8, 7500); }
    // Each write adds a newline: chunk k (a letter repeated) starts at k * 7501.
    const C: usize = 7501;
    if made {
        match mmap_file(big, 41 * C, false) {
            Ok(m) => {
                let at = |i: usize| unsafe { m.add(i).read_volatile() };
                ok("a 300 KiB private mapping", at(0) == b'a' && at(C) == b'b' && at(40 * C + 7499) == b'a' + 14 && at(40 * C + 7500) == b'\n');
                let _ = munmap(m, 41 * C);
            }
            Err(e) => { Line::new().s("filemap: 300 KiB mapping BAD: ").s(e.text()).say(); }
        }
        match mmap_file_shared(big, 41 * C, false, false) {
            Ok(m) => { ok("a 300 KiB shared mapping", unsafe { m.add(20 * C).read_volatile() } == b'u'); let _ = munmap(m, 41 * C); }
            Err(e) => { Line::new().s("filemap: 300 KiB shared mapping BAD: ").s(e.text()).say(); }
        }
        let mut r2 = [0u8; 1024];
        let _ = call_text(0x18, &[big], &mut r2);
    } else { say("filemap: writing the 300 KiB file BAD\n"); }
    ok("a missing file is refused", mmap_file(core::str::from_utf8(&miss[..q]).unwrap_or("/x"), 4096, false) == Err(Errno::NoEnt));
    say("filemap: done\n");
    0
}
