//! Archives there and back, read by and from another program (Python's `zipfile`), and damaged in every way.
use archive_logic::*;
use std::process::Command;

struct Rng(u64);
impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } fn below(&mut self, n: usize) -> usize { (self.next() % n as u64) as usize } }

const NOON: When = When { year: 2026, month: 12, day: 26, hour: 12, minute: 30, second: 58 };

fn pack(files: &[(&str, Option<Vec<u8>>)]) -> Vec<u8> {
    let (mut p, mut out) = (Packer::new(), Vec::new());
    for (name, data) in files {
        match data {
            None => p.folder(&mut out, name, NOON).unwrap(),
            Some(d) => { p.file(&mut out, name, NOON).unwrap(); while !p.step(&mut d.as_slice(), &mut out).unwrap() {} }
        }
        assert!(p.has(name));
    }
    assert_eq!(p.finish(&mut out), Ok(out.len() as u64));
    out
}

fn unpack(mut zip: &[u8], e: &Entry) -> Result<Vec<u8>, Why> {
    let (mut out, mut u) = (Vec::new(), Unpacker::new(&mut zip, e)?);
    while !u.step(&mut zip, &mut out)? { assert!(out.len() as u64 <= e.size); }
    Ok(out)
}

/// Text that packs well, noise that doesn't, nothing at all, and lengths about the pieces' ends.
fn samples() -> Vec<(&'static str, Option<Vec<u8>>)> {
    let mut r = Rng(7);
    let mut noise = |n: usize| (0..n).map(|_| r.next() as u8).collect::<Vec<u8>>();
    vec![("empty", Some(vec![])), ("one", Some(vec![7])), ("folder", None), ("folder/M\u{FC}ller \u{4E2D}.txt", Some(b"Hello, hello, hello\n".repeat(9000))),
        ("folder/zeros", Some(vec![0; 700_000])), ("noise", Some(noise(200_003))), ("piece", Some(noise(32 * 1024))), ("two", Some(b"ab".repeat(32 * 1024))), ("more", Some(noise(32 * 1024 + 1)))]
}

#[test]
fn there_and_back() {
    let files = samples();
    let zip = pack(&files);
    let list = open(&mut zip.as_slice()).unwrap();
    assert_eq!(list.len(), files.len());
    for (e, (name, data)) in list.iter().zip(&files) {
        assert_eq!((e.name.trim_end_matches('/'), e.dir, e.size), (*name, data.is_none(), data.as_ref().map_or(0, |d| d.len() as u64)));
        if let Some(d) = data { assert!(unpack(&zip, e).unwrap() == *d, "{name}"); }
    }
    assert!(zip.len() < 300_000, "{}", zip.len());
    assert_eq!(open(&mut pack(&[]).as_slice()), Ok(vec![]));
}

/// Runs a piece of Python with the archive's path; what it wrote.
fn python(code: &str, path: &std::path::Path) -> String {
    let out = Command::new("python3").args(["-I", "-c", code]).arg(path).output().expect("this test needs python3");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn another_program_reads_ours() {
    let path = std::env::temp_dir().join(format!("aurora-archive-{}-a.zip", std::process::id()));
    std::fs::write(&path, pack(&samples())).unwrap();
    let said = python("import sys,zipfile,zlib\nz=zipfile.ZipFile(sys.argv[1])\nassert z.testzip() is None\nfor i in z.infolist(): print(ascii(i.filename),i.is_dir(),i.file_size,oct(i.external_attr>>16),i.date_time,sep='|')", &path);
    std::fs::remove_file(&path).unwrap();
    let mut want = String::new();
    for (name, d) in samples() {
        let name: String = name.chars().map(|c| if c.is_ascii() { c.to_string() } else if (c as u32) < 256 { format!("\\x{:02x}", c as u32) } else { format!("\\u{:04x}", c as u32) }).collect();
        let (end, dir, n, rights) = match d { None => ("/", "True", 0, "0o40755"), Some(d) => ("", "False", d.len(), "0o100644") };
        want += &format!("'{name}{end}'|{dir}|{n}|{rights}|(2026, 12, 26, 12, 30, 58)\n");
    }
    assert_eq!(said, want);
}

#[test]
fn ours_reads_another_program_s() {
    let path = std::env::temp_dir().join(format!("aurora-archive-{}-b.zip", std::process::id()));
    // Stored and packed, a folder, a note at the end, one written with 64-bit lengths, something before it, and old names.
    let code = "import sys,zipfile\nopen(sys.argv[1],'wb').write(b'#!/bin/sh\\nexit\\n'*10)\nz=zipfile.ZipFile(sys.argv[1],'a')\nz.writestr('stored',b'as it is'*5000,0)\nz.writestr('packed',b'again and again '*9999,8)\nz.mkdir('dir')\n\
        w=z.open(zipfile.ZipInfo('dir/large'),'w',force_zip64=True); w.write(b'x'*100000); w.close()\nz.comment=b'a note PK'*99\nz.writestr('\\u00e9t\\u00e9',b'summer')\nz.close()";
    python(code, &path);
    let zip = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let list = open(&mut zip.as_slice()).unwrap();
    assert_eq!(list.iter().map(|e| (e.name.as_str(), e.dir, e.size)).collect::<Vec<_>>(), [("stored", false, 40000), ("packed", false, 159984), ("dir/", true, 0), ("dir/large", false, 100000), ("\u{E9}t\u{E9}", false, 6)]);
    assert!(unpack(&zip, &list[0]).unwrap() == b"as it is".repeat(5000) && unpack(&zip, &list[1]).unwrap() == b"again and again ".repeat(9999));
    assert!(unpack(&zip, &list[3]).unwrap() == vec![b'x'; 100000] && unpack(&zip, &list[4]).unwrap() == b"summer");
}

/// The last record of an archive in the 64-bit form, as one with very many files has it.
#[test]
fn numbers_of_64_bits() {
    let mut zip = pack(&[("a", Some(b"abc".to_vec()))]);
    let end = zip.len() - 22;
    let (len, start) = (u32::from_le_bytes(zip[end + 12..end + 16].try_into().unwrap()), u32::from_le_bytes(zip[end + 16..end + 20].try_into().unwrap()));
    let mut last = zip.split_off(end);
    let at = zip.len() as u64;
    zip.extend_from_slice(&0x0606_4B50u32.to_le_bytes()); zip.extend_from_slice(&44u64.to_le_bytes()); zip.extend_from_slice(&[45, 0, 45, 0]); zip.extend_from_slice(&[0; 8]);
    for v in [1, 1, len as u64, start as u64] { zip.extend_from_slice(&v.to_le_bytes()); }
    zip.extend_from_slice(&0x0706_4B50u32.to_le_bytes()); zip.extend_from_slice(&[0; 4]); zip.extend_from_slice(&at.to_le_bytes()); zip.extend_from_slice(&1u32.to_le_bytes());
    last[8..20].fill(0xFF);
    zip.extend_from_slice(&last);
    let list = open(&mut zip.as_slice()).unwrap();
    assert_eq!((list.len(), unpack(&zip, &list[0])), (1, Ok(b"abc".to_vec())));
    // The pointer leads out of the file, or round to itself.
    for to in [u64::MAX, u64::MAX - 55, zip.len() as u64, at + 10] { let mut z = zip.clone(); let p = z.len() - 22 - 12; z[p..p + 8].copy_from_slice(&to.to_le_bytes()); assert_eq!(open(&mut z.as_slice()), Err(Why::Damaged), "{to}"); }
}

#[test]
fn what_is_refused() {
    let zip = pack(&[("a", Some(b"abcabcabcabc".repeat(100))), ("b", Some(vec![1; 5000]))]);
    let list = |z: &[u8]| open(&mut &z[..]);
    assert_eq!((list(b""), list(b"PK"), list(&[0; 5000])), (Err(Why::NotAnArchive), Err(Why::NotAnArchive), Err(Why::NotAnArchive)));
    let dir = zip.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    let with = |at: usize, v: &[u8]| { let mut z = zip.clone(); z[at..at + v.len()].copy_from_slice(v); z };
    // It says that a file is longer or shorter than it is, or has another checksum, another way of packing, or a passphrase.
    let first = |z: &[u8]| list(z).and_then(|l| unpack(z, &l[0]));
    assert_eq!(first(&zip).map(|d| d.len()), Ok(1200));
    for (at, v, why) in [(24, vec![0xAF], Why::Damaged), (24, vec![0xB1], Why::Damaged), (24, vec![0xB0, 4, 0, 0x7F], Why::Damaged), (16, vec![9], Why::Damaged), (20, vec![3], Why::Damaged), (10, vec![14], Why::Method(14)), (8, vec![1, 8], Why::Encrypted), (42, vec![1], Why::Damaged), (42, vec![0, 0, 0, 0x7F], Why::Damaged)] {
        assert_eq!(first(&with(dir + at, &v)), Err(why), "{at} {v:?}");
    }
    // Both files are the same place in the archive: many of these would fill any disk.
    let big = pack(&[("a", Some(samples()[5].1.clone().unwrap())), ("b", Some(samples()[5].1.clone().unwrap()))]);
    let second = big.windows(4).enumerate().filter(|w| w.1 == b"PK\x01\x02").nth(1).unwrap().0;
    let mut twice = big.clone();
    twice[second + 42..second + 46].fill(0);
    assert!(list(&big).is_ok());
    let cut: Vec<u8> = [&twice[..210_000], &twice[big.windows(4).position(|w| w == b"PK\x01\x02").unwrap()..]].concat();
    let mut cut = cut; let n = cut.len(); let start = 210_000u32; cut[n - 6..n - 2].copy_from_slice(&start.to_le_bytes());
    assert_eq!(list(&cut), Err(Why::Damaged));
    // A part of an archive in several files, and one that says it has more in it than anyone needs.
    let end = zip.len() - 22;
    assert_eq!(list(&with(end + 4, &[1])), Err(Why::Split));
    assert_eq!(list(&with(end + 10, &[0xFE, 0xFF])), Err(Why::TooMuch));
    assert_eq!(list(&with(end + 10, &[3])), Err(Why::Damaged));
}

/// Whatever is done to an archive, reading it ends, and gives either what was packed or an error, but never more than was said.
#[test]
fn damaged_anywhere() {
    let files = [("a.txt", Some(b"The quick brown fox. ".repeat(40))), ("d", None), ("d/b", Some((0..=255u8).collect::<Vec<u8>>())), ("d/c", Some(vec![]))];
    let zip = pack(&files);
    let mut r = Rng(99);
    let (mut opened, mut whole) = (0, 0);
    for _ in 0..60_000 {
        let mut z = zip.clone();
        for _ in 0..1 + r.below(4) {
            let at = r.below(z.len());
            match r.below(5) { 0 => z[at] = r.next() as u8, 1 => z[at] ^= 1 << r.below(8), 2 => z[at] = [0, 0xFF][r.below(2)], 3 => { z.truncate(at.max(22)); } _ => { let b = r.next() as u8; z.insert(at, b); } }
        }
        let Ok(list) = open(&mut z.as_slice()) else { continue };
        opened += 1;
        for e in &list { let _ = place(&e.name); if let Ok(d) = unpack(&z, e) { assert_eq!(d.len() as u64, e.size); whole += 1; } }
    }
    assert!(opened > 5000 && whole > 5000, "{opened} {whole}");
}

struct Full(usize);
impl Sink for Full { fn write(&mut self, d: &[u8]) -> bool { self.0 = self.0.saturating_sub(d.len()); self.0 > 0 } }
struct Torn(Vec<u8>, u64);
impl Source for Torn { fn size(&self) -> u64 { self.0.len() as u64 } fn read_at(&mut self, off: u64, b: &mut [u8]) -> bool { off + (b.len() as u64) <= self.1 && self.0.as_slice().read_at(off, b) } }

#[test]
fn a_full_disk_and_a_stick_that_is_pulled() {
    let noise = samples()[5].1.clone().unwrap();
    let (mut p, mut full) = (Packer::new(), Full(100_000));
    p.file(&mut full, "a", NOON).unwrap();
    assert_eq!((0..100).find_map(|_| p.step(&mut noise.as_slice(), &mut full).err()), Some(Why::Io));
    let mut p = Packer::new();
    p.file(&mut Vec::new(), "a", NOON).unwrap();
    let mut torn = Torn(noise.clone(), 90_000);
    assert_eq!((0..100).find_map(|_| p.step(&mut torn, &mut Vec::new()).err()), Some(Why::Io));
    let zip = pack(&[("a", Some(noise))]);
    let e = open(&mut zip.as_slice()).unwrap().remove(0);
    let (mut u, mut full) = (Unpacker::new(&mut zip.as_slice(), &e).unwrap(), Full(50_000));
    assert_eq!((0..100).find_map(|_| u.step(&mut zip.as_slice(), &mut full).err()), Some(Why::Io));
    let mut torn = Torn(zip, 120_000);
    assert_eq!(open(&mut torn), Err(Why::Io));
    let mut u = Unpacker::new(&mut torn, &e).unwrap();
    assert_eq!((0..100).find_map(|_| u.step(&mut torn, &mut Vec::new()).err()), Some(Why::Io));
}
