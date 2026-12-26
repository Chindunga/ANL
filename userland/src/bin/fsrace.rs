//! Several programs in one folder at the same time: four copies of this one replace, read, move and remove the same
//! four files and add to the same log. What the file calls promise (ABI 1.11) must hold whoever comes in between: a
//! reader sees all of one write or none of it, and nothing added to a file is lost, doubled or torn. The first copy
//! then checks what is left. (`aurafs/tests/model.rs` checks one caller's operations against a model.)
//!
//! `fsrace labels`: what a program has read of a labelled file it cannot put where more people read. `fsrace labels new`
//! makes the folder `vault` before, which an administrator then labels.
//!
//! `fsrace long <MiB>`: a file of that length, longer than what the kernel would keep in memory, written, read and replaced.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::*;
#[path = "../svcfile.rs"]
mod svcfile;
use svcfile::{file_call, load, store};
heap!(1024 * 1024);
entry!(main);

const KIDS: u32 = 4;
const ROUNDS: u32 = 40;
/// A record of the log: `<copy> <number> ` and dots, a line of this many bytes.
const RECORD: usize = 48;
const DROP: u8 = 0x18;
const MOVE: u8 = 0x19;
const NEW_FOLDER: u8 = 0x15;
const READ: u8 = 0x13;
const PUT: u8 = 0x16;

fn ok(what: &str, good: bool) { say(&format!("fsrace: {} {}\n", what, if good { "ok" } else { "BAD" })); }

/// What copy `k` writes in round `r`: who, when, how long, then bytes that follow from these.
fn content(k: u32, r: u32, len: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(len);
    for x in [0x4543_4152, k, r, len as u32] { v.extend_from_slice(&x.to_le_bytes()); }
    v.extend((16..len).map(|i| (i as u32).wrapping_mul(31).wrapping_add(k * 101 + r * 7) as u8));
    v
}
/// Whether `d` is one whole write of one copy.
fn whole(d: &[u8]) -> bool {
    let w = |i: usize| d.get(4 * i..4 * i + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    d.len() >= 16 && w(3) as usize == d.len() && d == content(w(1), w(2), d.len())
}
/// The file is not there (moved or removed in between), or every slot for open files is taken: not a failure.
fn passing(e: &str) -> bool { ["not found", "no such", "try again", "too many"].iter().any(|t| e.to_ascii_lowercase().contains(t)) }

fn folder(reply: &mut [u8]) -> String {
    let n = call(&[0x12], reply);
    let head = String::from_utf8_lossy(&reply[..n]).into_owned();
    format!("{}/Library/Application Support/fsrace", head.split('\n').nth(2).unwrap_or("/home"))
}

/// One copy at work. Ends with how many records it added and, times 1000, how many
/// files it read, or -1 after the first thing that went wrong.
fn kid(k: u32) -> i32 {
    let mut reply = alloc::vec![0u8; 512 + sysabi::FILE_CHUNK_MAX];
    let dir = folder(&mut reply);
    let mut rnd = 0x9E37_79B9u32.wrapping_mul(k + 1);
    let (mut added, mut seen) = (0, 0);
    for r in 0..ROUNDS {
        rnd ^= rnd << 13; rnd ^= rnd >> 17; rnd ^= rnd << 5;
        let f = |i: u32| format!("{}/f{}", dir, i % 4);
        let path = f(rnd >> 8);
        let wrong = match rnd % 8 {
            0..=2 => store(&path, "w", &content(k, r, 16 + (rnd >> 12) as usize % 20_000), &mut reply).err().filter(|e| !passing(e)),
            3..=5 => match load(&path, &mut reply) {
                Ok(d) if !whole(&d) => Some(format!("{} is not one whole write ({} bytes)", path, d.len())),
                Ok(_) => { seen += 1; None }
                Err(e) if !passing(&e) => Some(e),
                _ => None,
            },
            // The shell's calls answer in words; what they did shows in the files.
            6 => { let _ = file_call(MOVE, &[path.as_bytes(), f((rnd >> 8) + 1).as_bytes()], &mut reply); None }
            _ => { let _ = file_call(DROP, &[path.as_bytes()], &mut reply); None }
        };
        if let Some(e) = wrong { say(&format!("fsrace: copy {} round {}: {}\n", k, r, e)); return -1; }
        if r % 2 == 0 {
            let mut line = format!("{} {} ", k, added);
            while line.len() < RECORD - 1 { line.push('.'); }
            line.push('\n');
            match store(&format!("{}/log", dir), "a", line.as_bytes(), &mut reply) {
                Ok(()) => added += 1,
                Err(e) if passing(&e) => {}
                Err(e) => { say(&format!("fsrace: copy {} round {}: adding: {}\n", k, r, e)); return -1; }
            }
        }
    }
    added + 1000 * seen
}

/// Byte `i` of the long file of version `v`. (Not alike from one part to the next, so a part in a wrong place shows.)
fn at(v: u32, i: usize) -> u8 { ((i as u32 ^ v).wrapping_mul(0x9E37_79B1) >> 24) as u8 }
/// Opens `path` to be written and hands over `size` bytes of version `v`, without closing it. Answers the file's number.
fn begin(path: &str, v: u32, size: usize, reply: &mut [u8]) -> Result<String, String> {
    let (line, _) = file_call(sysabi::CALL_OPEN, &[path.as_bytes(), b"w"], reply)?;
    let id = String::from(line.split(' ').next().unwrap_or(""));
    let mut sent = 0;
    while sent < size {
        let n = (size - sent).min(sysabi::NET_CHUNK_MAX);
        let mut req = Vec::with_capacity(id.len() + 1 + n);
        req.extend_from_slice(id.as_bytes()); req.push(0);
        req.extend((sent..sent + n).map(|i| at(v, i)));
        sent += n;
        if file_call(sysabi::CALL_FWRITE, &[&req], reply)?.0.parse() != Ok(sent) { return Err(String::from("not all of it was taken")); }
    }
    Ok(id)
}
/// Whether `path` is version `v` of `size` bytes: all of it, or a part here and there.
fn is(path: &str, v: u32, size: usize, all: bool, reply: &mut [u8]) -> Result<bool, String> {
    let (line, _) = file_call(sysabi::CALL_OPEN, &[path.as_bytes(), b"r"], reply)?;
    let mut w = line.split(' ');
    let id = String::from(w.next().unwrap_or(""));
    let mut same = w.next().and_then(|s| s.parse().ok()) == Some(size);
    let (mut off, step) = (0, if all { 0 } else { size / 37 });
    while same && off < size {
        let (o, l) = (format!("{}", off), format!("{}", (size - off).min(if all { sysabi::FILE_CHUNK_MAX } else { 5000 })));
        let (_, d) = file_call(sysabi::CALL_FREAD, &[id.as_bytes(), o.as_bytes(), l.as_bytes()], reply)?;
        same = !d.is_empty() && d.iter().enumerate().all(|(i, b)| *b == at(v, off + i));
        off += d.len() + step;
    }
    let _ = file_call(sysabi::CALL_CLOSE, &[id.as_bytes()], reply);
    Ok(same)
}
/// `vault/plan.txt` is labelled above `open.txt` beside it. Each way of reading in a process of its own, as what a process has
/// read stays with it.
fn labels(way: &str) -> i32 {
    let mut reply = alloc::vec![0u8; 512 + sysabi::FILE_CHUNK_MAX];
    let dir = folder(&mut reply);
    let (vault, secret, open) = (format!("{}/vault", dir), format!("{}/vault/plan.txt", dir), format!("{}/open.txt", dir));
    let (secret, open) = (&secret[..], &open[..]);
    let r = &mut reply[..];
    let said = |id: u8, args: &[&str], r: &mut [u8]| {
        let mut req = alloc::vec![id, b'/'];
        for a in args { req.push(0); req.extend_from_slice(a.as_bytes()); }
        let n = call(&req, r);
        String::from_utf8_lossy(&r[..n]).into_owned()
    };
    let refused = |t: &str| t.contains("it may not store it in");
    match way {
        "new" => {
            for d in [&dir, &vault] { let _ = file_call(NEW_FOLDER, &[d.as_bytes()], r); }
            ok("the files for the labels are made", store(secret, "w", b"launch at dawn", r).is_ok() && store(open, "w", b"for everybody", r).is_ok());
            say("fsrace: done\n");
        }
        "call" => {
            let before = !refused(&said(PUT, &[open, "nothing"], r));
            let read = said(READ, &[secret], r).contains("launch");
            let after = refused(&said(PUT, &[open, "launch"], r)) && file_call(sysabi::CALL_OPEN, &[open.as_bytes(), b"w"], r).is_err();
            ok("what the read call gave a program stays above the label", before && read && after);
        }
        "map" => {
            let read = mmap_file(secret, 4096, false).is_ok_and(|p| unsafe { core::slice::from_raw_parts(p, 6) } == b"launch");
            let after = refused(&said(PUT, &[open, "launch"], r)) && mmap_file_shared(open, 4096, true, true).is_err() && mmap_file_shared(open, 4096, false, false).is_ok();
            ok("what a program read in a mapped file stays above the label", read && after);
        }
        "mapped" => {
            let first = mmap_file_shared(open, 4096, true, true).is_ok();
            let after = mmap_file(secret, 4096, false).is_err() && !said(READ, &[secret], r).contains("launch") && file_call(sysabi::CALL_OPEN, &[secret.as_bytes(), b"r"], r).is_err();
            ok("a program that writes to a mapped file is not given what may not go there", first && after);
        }
        _ => {
            for w in ["call", "map", "mapped"] { let _ = spawn_with_args("fsrace", format!("labels\0{}\0", w).as_bytes()).and_then(wait); }
            say("fsrace: done\n");
        }
    }
    0
}

fn long(size: usize) -> Result<(), String> {
    let mut reply = alloc::vec![0u8; 512 + sysabi::FILE_CHUNK_MAX];
    let r = &mut reply[..];
    let dir = folder(r);
    let _ = file_call(NEW_FOLDER, &[dir.as_bytes()], r);
    let path = format!("{}/long", dir);
    let _ = file_call(DROP, &[path.as_bytes()], r);
    let t0 = uptime_ms();
    let id = begin(&path, 1, size, r)?;
    ok("a long file is not there before it is whole", is(&path, 1, size, false, r).is_err());
    file_call(sysabi::CALL_CLOSE, &[id.as_bytes()], r)?;
    let t1 = uptime_ms();
    let same = is(&path, 1, size, true, r)?;
    ok("a long file is as it was written", same);
    say(&format!("fsrace: {} bytes written in {} ms, read in {} ms\n", size, t1 - t0, uptime_ms() - t1));
    // Another version of a third, thrown away; the first one stays. Then one that replaces it.
    let id = begin(&path, 2, size / 3, r)?;
    file_call(sysabi::CALL_CLOSE, &[id.as_bytes(), b"drop"], r)?;
    let same = is(&path, 1, size, false, r)?;
    ok("a write that is given up leaves the file as it was", same);
    let id = begin(&path, 3, size / 3, r)?;
    let before = is(&path, 1, size, false, r)?;
    file_call(sysabi::CALL_CLOSE, &[id.as_bytes()], r)?;
    let after = is(&path, 3, size / 3, true, r)?;
    ok("a write that is finished replaces it at once", before && after);
    let _ = file_call(DROP, &[path.as_bytes()], r);
    Ok(())
}

fn main() -> i32 {
    heap_init();
    let mut b = [0u8; 64];
    let block = args_into(&mut b);
    let mut l = arg_block(block).0.skip_while(|x| *x != "labels");
    if l.next().is_some() { return labels(l.next().unwrap_or("")); }
    if let Some(mib) = arg_block(block).0.skip_while(|x| *x != "long").nth(1).and_then(|x| x.parse::<usize>().ok()) {
        if let Err(e) = long(mib << 20) { say(&format!("fsrace: long BAD: {}\n", e)); }
        say("fsrace: done\n");
        return 0;
    }
    let mut a = arg_block(block).0.skip_while(|x| *x != "copy").skip(1);
    if let Some(k) = a.next().and_then(|x| x.parse().ok()) { return kid(k); }
    let mut reply = alloc::vec![0u8; 512 + sysabi::FILE_CHUNK_MAX];
    let dir = folder(&mut reply);
    let _ = file_call(NEW_FOLDER, &[dir.as_bytes()], &mut reply);
    for f in ["f0", "f1", "f2", "f3", "log"] { let _ = file_call(DROP, &[format!("{}/{}", dir, f).as_bytes()], &mut reply); }
    let t0 = uptime_ms();
    let kids: Vec<_> = (0..KIDS).map(|k| spawn_with_args("fsrace", format!("copy\0{}\0", k).as_bytes())).collect();
    let mut added = [0i64; KIDS as usize];
    for (n, k) in added.iter_mut().zip(&kids) { *n = k.and_then(wait).map_or(-1, |x| x.1); }
    ok("four copies worked in one folder without an error", added.iter().all(|&n| n >= 0));
    let seen: i64 = added.iter().map(|n| n / 1000).sum();
    ok("they read files the others had written", seen >= 10);
    for n in added.iter_mut() { *n %= 1000; }
    let log = load(&format!("{}/log", dir), &mut reply).unwrap_or_default();
    let mut next = [0i64; KIDS as usize];
    let mut right = log.len() % RECORD == 0;
    for l in log.chunks(RECORD) {
        let t = core::str::from_utf8(l).unwrap_or("");
        let mut w = t.split(' ');
        let (k, n) = (w.next().and_then(|x| x.parse::<usize>().ok()).unwrap_or(99), w.next().and_then(|x| x.parse::<i64>().ok()));
        right &= t.ends_with(".\n") && next.get(k).is_some_and(|x| Some(*x) == n);
        if let Some(x) = next.get_mut(k) { *x += 1; }
    }
    ok("every record added is in the log once, whole and in order", right && next == added && added.iter().sum::<i64>() > 0);
    let left: Vec<_> = (0..4).filter_map(|i| load(&format!("{}/f{}", dir, i), &mut reply).ok()).collect();
    ok("each file left is one whole write", left.iter().all(|d| whole(d)));
    say(&format!("fsrace: {} reads, {} records from {} copies and {} files after {} ms\n", seen, log.len() / RECORD, KIDS, left.len(), uptime_ms() - t0));
    say("fsrace: done\n");
    0
}
