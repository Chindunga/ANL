//! Contents of files that nobody seals, with sums that say whether a block is what was written there.
//!
//! Every stored block is up to 4088 bytes of the file and, right behind them, two CRC-32C of four bytes each: one over
//! the even words of eight bytes, one over the odd ones. Both begin with the number of the inode, the number of the block
//! in the file, and the file's stamp, which every writing of the whole file gives it anew. The stamp is in the inode, and
//! so are the sums of the last block, the only one that is written more than once under one stamp (when the file is added
//! to). The inode has a checksum of its own. So what a block of another file, of another place in this one or of an earlier
//! version holds is noticed too: a disk that wrote to the wrong place, or lost a write without a word.
//!
//! A single wrong bit is put right: only one place in the block explains the sum that is wrong, and the other sum holds.
//! For anything longer, such as a sector of something else, both are wrong, so that is not taken for one.
//!
//! These sums are against faults, not against people: whoever writes to the disk can make them. Private files are sealed
//! (`sealed.rs`), which is proof against both.
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, Ordering};
use crate::{FsError, Result, BLOCK, CRC_C};

/// The bytes of a file in a full block, and what its sums take.
pub(crate) const BODY: usize = BLOCK - SUMS;
pub(crate) const SUMS: usize = 8;
/// Whose contents these are, and which writing of them.
#[derive(Clone, Copy)]
pub(crate) struct Of { pub ino: u32, pub stamp: u32 }

/// How long a file of `len` bytes is as it is stored.
pub(crate) fn stored_len(len: u64) -> u64 { len + len.div_ceil(BODY as u64) * SUMS as u64 }
/// The length of a file that takes `stored` bytes; None if none does.
pub(crate) fn plain_len(stored: u64) -> Option<u64> {
    let last = stored % BLOCK as u64;
    if last != 0 && last <= SUMS as u64 { return None; }
    Some(stored - stored.div_ceil(BLOCK as u64) * SUMS as u64)
}

/// Whether the processor has the instruction for CRC-32C (0: not asked yet).
static HAS: AtomicU8 = AtomicU8::new(0);
#[cfg(target_arch = "x86_64")]
fn has() -> bool {
    match HAS.load(Ordering::Relaxed) {
        0 => { let yes = core::arch::x86_64::__cpuid(1).ecx & 1 << 20 != 0; HAS.store(1 + yes as u8, Ordering::Relaxed); yes }
        n => n == 2,
    }
}
#[cfg(not(target_arch = "x86_64"))]
fn has() -> bool { false }

/// One more word of a sum.
fn by_table(mut c: u32, word: u64) -> u32 {
    for b in word.to_le_bytes() { c = CRC_C[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8); }
    c
}
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn by_instruction(c: u32, word: u64) -> u32 {
    let mut c = u64::from(c);
    // SAFETY: works on registers alone. Only called when the processor has it (`has`).
    unsafe { core::arch::asm!("crc32 {}, {}", inout(reg) c, in(reg) word, options(pure, nomem, nostack, preserves_flags)) };
    c as u32
}
#[cfg(not(target_arch = "x86_64"))]
fn by_instruction(c: u32, word: u64) -> u32 { by_table(c, word) }

#[inline(always)]
fn run(step: impl Fn(u32, u64) -> u32, of: Of, number: u32, body: &[u8]) -> (u32, u32) {
    let head = u64::from(of.ino) | u64::from(number) << 32;
    // (In another order, so that no other stamp makes up for another number in both.)
    let (mut a, mut b) = (step(step(!0, head), of.stamp.into()), step(step(!0, of.stamp.into()), head));
    let mut pairs = body.chunks_exact(16);
    for p in &mut pairs {
        a = step(a, u64::from_le_bytes([p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7]]));
        b = step(b, u64::from_le_bytes([p[8], p[9], p[10], p[11], p[12], p[13], p[14], p[15]]));
    }
    // What does not fill two words is as if zeros followed; how long the file is stands in its record.
    let rest = pairs.remainder();
    if !rest.is_empty() {
        let mut last = [0u8; 16];
        last[..rest.len()].copy_from_slice(rest);
        let [w0, w1] = [0, 8].map(|i| u64::from_le_bytes([last[i], last[i + 1], last[i + 2], last[i + 3], last[i + 4], last[i + 5], last[i + 6], last[i + 7]]));
        (a, b) = (step(a, w0), step(b, w1));
    }
    (!a, !b)
}

/// The sums of block `number` of a file, which holds `body`.
pub(crate) fn sums(of: Of, number: u32, body: &[u8]) -> u64 {
    let (a, b) = if has() { run(by_instruction, of, number, body) } else { run(by_table, of, number, body) };
    u64::from(a) | u64::from(b) << 32
}

/// The sums at the end of a stored block.
pub(crate) fn sums_of(stored: &[u8]) -> Result<u64> {
    stored.len().checked_sub(SUMS).and_then(|at| stored[at..].try_into().ok()).map(u64::from_le_bytes).ok_or(FsError::Corrupt)
}

/// `body` as it is stored, and the sums of the last block.
pub(crate) fn wrap(of: Of, body: &[u8]) -> Result<(Vec<u8>, u64)> {
    if u32::try_from(body.len().div_ceil(BODY)).is_err() { return Err(FsError::TooLarge); }
    let (mut out, mut last) = (Vec::new(), 0);
    out.try_reserve_exact(stored_len(body.len() as u64) as usize).map_err(|_| FsError::NoMemory)?;
    for (i, part) in body.chunks(BODY).enumerate() {
        last = sums(of, i as u32, part);
        out.extend_from_slice(part);
        out.extend_from_slice(&last.to_le_bytes());
    }
    Ok((out, last))
}

/// Whether a stored block is what was written there. Ok(true): it was but for one bit, which is put right now.
pub(crate) fn hold(of: Of, number: u32, stored: &mut [u8]) -> Result<bool> {
    let there = sums_of(stored)?;
    let at = stored.len() - SUMS;
    if at == 0 { return Err(FsError::Corrupt); }
    let is = sums(of, number, &stored[..at]);
    if is == there { return Ok(false); }
    let (x, y) = ((is ^ there) as u32, ((is ^ there) >> 32) as u32);
    if x != 0 && y != 0 { return Err(FsError::Corrupt); }
    let (odd, wrong) = if x != 0 { (0, x) } else { (1, y) };
    // A bit of the sum itself, or one bit of the words it is over.
    let bit = if wrong.is_power_of_two() { Some((at + odd * 4) * 8 + wrong.trailing_zeros() as usize) } else { find_bit(at, odd, wrong) };
    let bit = bit.ok_or(FsError::Corrupt)?;
    stored[bit / 8] ^= 1 << (bit % 8);
    if sums(of, number, &stored[..at]) == sums_of(stored)? { Ok(true) } else { Err(FsError::Corrupt) }
}

/// The stamp that a block was written with, for a file whose record is damaged. None if it is no block of file `ino`, or
/// not in that place.
pub(crate) fn stamp_of(ino: u32, number: u32, stored: &[u8]) -> Option<u32> {
    let there = sums_of(stored).ok()?;
    let body = &stored[..stored.len() - SUMS];
    if body.is_empty() { return None; }
    // The first sum with no stamp differs by what the stamp became on the way through the words behind it. Every entry of
    // the table has another top byte, so each step of that can be taken back.
    let mut d = (sums(Of { ino, stamp: 0 }, number, body) ^ there) as u32;
    let mut top = [0u8; 256];
    for (i, c) in CRC_C.iter().enumerate() { top[(c >> 24) as usize] = i as u8; }
    for _ in 0..8 * (1 + body.len().div_ceil(16)) {
        let i = top[(d >> 24) as usize];
        d = (d ^ CRC_C[i as usize]) << 8 | u32::from(i);
    }
    (sums(Of { ino, stamp: d }, number, body) == there).then_some(d)
}

/// Which bit of the even (0) or odd (1) words of `len` bytes changes their sum by `wrong`.
fn find_bit(len: usize, odd: usize, wrong: u32) -> Option<usize> {
    // The words there are, the last filled up with zeros.
    let words = len.div_ceil(16);
    // From the last word back: what a change there does to the sum, and what one word earlier does is that a word further.
    let mut now: [u32; 64] = core::array::from_fn(|i| by_table(0, 1 << i));
    let mut found = None;
    for w in (0..words).rev() {
        for (i, d) in now.iter_mut().enumerate() {
            let at = (w * 16 + odd * 8) * 8 + i;
            if *d == wrong && at / 8 < len { if found.is_some() { return None; } found = Some(at); }
            *d = by_table(*d, 0);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn body(n: usize) -> Vec<u8> { (0..n as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect() }

    #[test]
    fn lengths_go_both_ways() {
        for n in (0..3 * BLOCK as u64).chain([u64::from(u32::MAX) * 3]) {
            let s = stored_len(n);
            assert_eq!(plain_len(s), Some(n));
            assert_eq!(s.div_ceil(BLOCK as u64), n.div_ceil(BODY as u64));
        }
        for last in 1..=SUMS as u64 { assert_eq!(plain_len(BLOCK as u64 + last), None, "a block with nothing in it"); }
    }

    const OF: Of = Of { ino: 12, stamp: 0xFEED_0001 };

    #[test]
    fn both_ways_to_add_up_agree() {
        // CRC-32C of 32 zeros, as RFC 3720 (B.4) has it.
        assert_eq!(!(0..4).fold(!0, |c, _| by_table(c, 0)), 0x8A91_36AA);
        for n in [1, 7, 8, 9, 15, 16, 17, 1000, BODY] {
            let b = body(n);
            if has() { assert_eq!(run(by_table, OF, 3, &b), run(by_instruction, OF, 3, &b)); }
        }
    }

    #[test]
    fn any_one_bit_is_put_right() {
        for n in [1usize, 5, 8, 13, 24, 100, BODY] {
            let (good, _) = wrap(OF, &body(n)).unwrap();
            for bit in (0..good.len() * 8).step_by(if n > 100 { 97 } else { 1 }) {
                let mut b = good.clone();
                b[bit / 8] ^= 1 << (bit % 8);
                assert_eq!(hold(OF, 0, &mut b), Ok(true), "{n} {bit}");
                assert_eq!(b, good, "{n} {bit}");
            }
        }
    }

    #[test]
    fn what_was_not_written_there_is_noticed() {
        let whole = body(BODY * 2 + 10);
        let (good, last) = wrap(OF, &whole).unwrap();
        assert_eq!((good.len(), sums_of(&good).unwrap()), (stored_len(whole.len() as u64) as usize, last));
        let block = |i: usize| good[i * BLOCK..((i + 1) * BLOCK).min(good.len())].to_vec();
        for i in 0..3 { assert_eq!((hold(OF, i as u32, &mut block(i)), stamp_of(OF.ino, i as u32, &block(i))), (Ok(false), Some(OF.stamp))); }
        assert_eq!((hold(Of { ino: 13, ..OF }, 1, &mut block(1)), stamp_of(13, 1, &block(1))), (Err(FsError::Corrupt), None), "another file's");
        assert_eq!((hold(OF, 2, &mut block(1)), stamp_of(OF.ino, 2, &block(1))), (Err(FsError::Corrupt), None), "another place");
        assert_eq!(hold(Of { stamp: 1, ..OF }, 1, &mut block(1)), Err(FsError::Corrupt), "another version");
        assert_eq!(hold(OF, 0, &mut vec![0; BLOCK]), Err(FsError::Corrupt), "zeros");
        // Sectors of something else, and runs of wrong bytes.
        for at in (0..BLOCK).step_by(512) { let mut b = block(0); for (i, x) in b[at..at + 512].iter_mut().enumerate() { *x = x.wrapping_add(i as u8 | 1); } assert_eq!(hold(OF, 0, &mut b), Err(FsError::Corrupt), "{at}"); }
        for at in (0..BLOCK - 20).step_by(7) { let mut b = block(0); for x in &mut b[at..at + 20] { *x ^= 0x5A; } assert_eq!(hold(OF, 0, &mut b), Err(FsError::Corrupt), "{at}"); }
        // Any two bits, in the same word and far apart.
        for i in (0..BLOCK * 8 - 70).step_by(131) { for d in [1, 63, 64, 65, 30_000] {
            let mut b = block(0);
            for bit in [i, (i + d) % (BLOCK * 8)] { b[bit / 8] ^= 1 << (bit % 8); }
            assert_eq!(hold(OF, 0, &mut b), Err(FsError::Corrupt), "{i} {d}");
        } }
        // Half of it from the version before.
        let mut two = wrap(OF, &whole.iter().map(|b| b ^ 1).collect::<Vec<_>>()).unwrap().0;
        two[2048..4096].copy_from_slice(&good[2048..4096]);
        assert_eq!(hold(OF, 0, &mut two[..BLOCK]), Err(FsError::Corrupt), "torn");
    }
}
