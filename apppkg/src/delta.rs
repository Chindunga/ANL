//! Delta updates: the bytes that turn one signed package into the next.
//!
//! A delta is `"AAD1"`, the app name (u8 length, bytes), the versions it goes from and to (three u16 LE
//! each), the SHA-256 of the package it applies to, the SHA-256 and length (u32 LE) of the package it makes,
//! then operations: `0` COPY (offset u32, length u32) from the old package, `1` INSERT (length u32, bytes).
//!
//! A delta is not signed: applying it checks the old package's hash, every bound and the new package's hash,
//! and the result is installed only if it is a package signed by the build key (with the usual revocation and
//! version checks), so a forged or damaged delta can only fail.
use alloc::string::String;
use alloc::vec::Vec;
use alloc::collections::BTreeMap;

pub const MAGIC: &[u8; 4] = b"AAD1";
/// Largest package a delta may make.
pub const MAX_TARGET: usize = 32 << 20;
/// Bytes compared per block when looking for copies.
const BLOCK: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub name: String,
    pub from: (u16, u16, u16),
    pub to: (u16, u16, u16),
    pub base: [u8; 32],
    pub target: [u8; 32],
    pub target_len: usize,
}

fn ver(b: &[u8]) -> (u16, u16, u16) {
    (u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]]), u16::from_le_bytes([b[4], b[5]]))
}

/// Reads the header; returns it and where the operations start.
pub fn header(d: &[u8]) -> Result<(Header, usize), &'static str> {
    if d.len() < 5 || &d[..4] != MAGIC { return Err("not a package delta"); }
    let n = d[4] as usize;
    if n == 0 || n > crate::MAX_NAME { return Err("bad app name in delta"); }
    let fixed = 5 + n + 12 + 64 + 4;
    if d.len() < fixed { return Err("truncated delta"); }
    let name = core::str::from_utf8(&d[5..5 + n]).map_err(|_| "bad app name in delta")?;
    let at = 5 + n;
    let mut base = [0u8; 32];
    let mut target = [0u8; 32];
    base.copy_from_slice(&d[at + 12..at + 44]);
    target.copy_from_slice(&d[at + 44..at + 76]);
    let target_len = u32::from_le_bytes(d[at + 76..at + 80].try_into().unwrap()) as usize;
    if target_len > MAX_TARGET { return Err("delta makes a package that is too large"); }
    Ok((Header { name: String::from(name), from: ver(&d[at..at + 6]), to: ver(&d[at + 6..at + 12]), base, target, target_len }, fixed))
}

/// Applies `d` to `old`, the package it was made from. The result has the hash the delta names.
pub fn apply(old: &[u8], d: &[u8]) -> Result<Vec<u8>, &'static str> {
    let (h, mut at) = header(d)?;
    if aurora_crypto::sha256(&[old]) != h.base { return Err("the delta is for another version of this package"); }
    let mut out: Vec<u8> = Vec::new();
    out.try_reserve_exact(h.target_len).map_err(|_| "out of memory")?;
    let u32_at = |i: usize| -> Result<usize, &'static str> {
        d.get(i..i + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize).ok_or("truncated delta")
    };
    while at < d.len() {
        match d[at] {
            0 => {
                let (off, len) = (u32_at(at + 1)?, u32_at(at + 5)?);
                let src = off.checked_add(len).and_then(|end| old.get(off..end)).ok_or("delta copies outside the old package")?;
                if out.len() + len > h.target_len { return Err("delta makes more bytes than it says"); }
                out.extend_from_slice(src);
                at += 9;
            }
            1 => {
                let len = u32_at(at + 1)?;
                let src = (at + 5).checked_add(len).and_then(|end| d.get(at + 5..end)).ok_or("truncated delta")?;
                if out.len() + len > h.target_len { return Err("delta makes more bytes than it says"); }
                out.extend_from_slice(src);
                at += 5 + len;
            }
            _ => return Err("unknown delta operation"),
        }
    }
    if out.len() != h.target_len || aurora_crypto::sha256(&[&out]) != h.target { return Err("the delta did not make the package it names"); }
    Ok(out)
}

fn key(b: &[u8]) -> u64 {
    let mut k = 0xcbf2_9ce4_8422_2325u64;
    for &x in b { k = (k ^ x as u64).wrapping_mul(0x100_0000_01b3); }
    k
}

/// Makes the delta from package `old` to package `new` (both whole signed files) of app `name`.
pub fn make(name: &str, from: (u16, u16, u16), to: (u16, u16, u16), old: &[u8], new: &[u8]) -> Result<Vec<u8>, &'static str> {
    if name.is_empty() || name.len() > crate::MAX_NAME { return Err("bad app name"); }
    if new.len() > MAX_TARGET || old.len() > u32::MAX as usize { return Err("package too large for a delta"); }
    let mut d = Vec::new();
    d.extend_from_slice(MAGIC);
    d.push(name.len() as u8);
    d.extend_from_slice(name.as_bytes());
    for v in [from.0, from.1, from.2, to.0, to.1, to.2] { d.extend_from_slice(&v.to_le_bytes()); }
    d.extend_from_slice(&aurora_crypto::sha256(&[old]));
    d.extend_from_slice(&aurora_crypto::sha256(&[new]));
    d.extend_from_slice(&(new.len() as u32).to_le_bytes());
    // Index the old package by aligned blocks, then walk the new one: a block found in the old package is
    // grown in both directions and copied; everything else is inserted.
    let mut index: BTreeMap<u64, u32> = BTreeMap::new();
    let mut i = 0;
    while i + BLOCK <= old.len() { index.entry(key(&old[i..i + BLOCK])).or_insert(i as u32); i += BLOCK; }
    let mut pending = 0; // start of bytes not yet emitted
    let mut j = 0;
    let flush = |d: &mut Vec<u8>, bytes: &[u8]| {
        if bytes.is_empty() { return; }
        d.push(1);
        d.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        d.extend_from_slice(bytes);
    };
    while j + BLOCK <= new.len() {
        let hit = index.get(&key(&new[j..j + BLOCK])).map(|&o| o as usize).filter(|&o| old[o..o + BLOCK] == new[j..j + BLOCK]);
        let Some(o) = hit else { j += 1; continue };
        let (mut s_old, mut s_new) = (o, j);
        while s_old > 0 && s_new > pending && old[s_old - 1] == new[s_new - 1] { s_old -= 1; s_new -= 1; }
        let (mut e_old, mut e_new) = (o + BLOCK, j + BLOCK);
        while e_old < old.len() && e_new < new.len() && old[e_old] == new[e_new] { e_old += 1; e_new += 1; }
        flush(&mut d, &new[pending..s_new]);
        d.push(0);
        d.extend_from_slice(&(s_old as u32).to_le_bytes());
        d.extend_from_slice(&((e_new - s_new) as u32).to_le_bytes());
        pending = e_new;
        j = e_new;
    }
    flush(&mut d, &new[pending..]);
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;

    fn bytes(seed: u64, n: usize) -> Vec<u8> {
        let mut x = seed;
        (0..n).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect()
    }

    #[test]
    fn round_trip_is_small_for_a_small_change() {
        let old = bytes(1, 100_000);
        let mut new = old.clone();
        new[50_000..50_010].copy_from_slice(b"0123456789");
        new.splice(70_000..70_000, b"inserted text".iter().copied());
        new.truncate(95_000);
        let d = make("demo", (1, 0, 0), (1, 1, 0), &old, &new).unwrap();
        assert!(d.len() < 1000, "delta of {} bytes", d.len());
        assert_eq!(apply(&old, &d).unwrap(), new);
        let (h, _) = header(&d).unwrap();
        assert_eq!((h.name.as_str(), h.from, h.to, h.target_len), ("demo", (1, 0, 0), (1, 1, 0), 95_000));
    }

    #[test]
    fn unrelated_files_still_round_trip() {
        let (old, new) = (bytes(2, 5000), bytes(3, 7000));
        let d = make("x", (0, 1, 0), (0, 2, 0), &old, &new).unwrap();
        assert_eq!(apply(&old, &d).unwrap(), new);
        assert_eq!(apply(&[], &make("x", (0, 1, 0), (0, 2, 0), &[], &new).unwrap()).unwrap(), new);
    }

    #[test]
    fn wrong_base_and_damage_are_refused() {
        let old = bytes(4, 20_000);
        let mut new = old.clone();
        new[10] ^= 1;
        let d = make("demo", (1, 0, 0), (1, 0, 1), &old, &new).unwrap();
        assert_eq!(apply(&new, &d), Err("the delta is for another version of this package"));
        // Every single-byte change of the delta fails cleanly (never panics, never makes other bytes).
        for i in 0..d.len() {
            let mut bad = d.clone();
            bad[i] ^= 0x41;
            if let Ok(out) = apply(&old, &bad) { assert_eq!(out, new, "byte {i}"); }
        }
        for n in 0..d.len() { if let Ok(out) = apply(&old, &d[..n]) { assert_eq!(out, new); } }
        assert!(header(b"AAD1").is_err() && header(b"nope").is_err());
    }
}
