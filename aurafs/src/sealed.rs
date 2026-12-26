//! Private file contents sealed block by block, so that an append seals only the end of the file.
//!
//! Every stored block is `nonce (24) || ciphertext || tag (16)`: 4056 bytes of plaintext in 4096, fewer in the last.
//! The associated data of each names the inode, the owner, its number, whether it is the last, and the tag of the
//! block before it. That chain gives what one seal over the whole file gives: a block cannot be exchanged, moved,
//! dropped or taken from an earlier version of the file, and the file cannot be cut short. Only a whole earlier
//! version put back in full still opens, as before.
use alloc::vec::Vec;
use aurora_crypto::aead::{self, OVERHEAD, TAG};
use crate::{FsError, Result, BLOCK};

/// Plaintext bytes in a full block.
pub(crate) const BODY: usize = BLOCK - OVERHEAD;
/// The tag before the first block.
pub(crate) const START: [u8; TAG] = [0; TAG];

/// Whose contents these are.
#[derive(Clone, Copy)]
pub(crate) struct Of { pub ino: u32, pub owner: u32 }

fn aad(of: Of, number: u32, last: bool, before: &[u8; TAG]) -> [u8; 21 + TAG] {
    let mut a = [0u8; 21 + TAG];
    a[..8].copy_from_slice(b"aurafs-c");
    a[8..12].copy_from_slice(&of.ino.to_le_bytes());
    a[12..16].copy_from_slice(&of.owner.to_le_bytes());
    a[16..20].copy_from_slice(&number.to_le_bytes());
    a[20] = last as u8;
    a[21..].copy_from_slice(before);
    a
}

/// The tag at the end of a stored block.
pub(crate) fn tag_of(stored: &[u8]) -> Result<[u8; TAG]> {
    stored.len().checked_sub(TAG).and_then(|at| stored[at..].try_into().ok()).ok_or(FsError::Corrupt)
}

/// The plaintext length of `stored` bytes; None if no file has that many.
pub(crate) fn plain_len(stored: u64) -> Option<u64> {
    let last = stored % BLOCK as u64;
    if stored == 0 || (last != 0 && last < OVERHEAD as u64) { return None; }
    Some(stored - stored.div_ceil(BLOCK as u64) * OVERHEAD as u64)
}

/// Seals `body`, the end of a file from block `first` on; `before` is the tag of the block ahead of it. An empty
/// file is one block that holds nothing.
pub(crate) fn seal(key: &[u8; 32], of: Of, first: u32, before: [u8; TAG], body: &[u8]) -> Result<Vec<u8>> {
    seal_part(key, of, first, before, body, true)
}

/// Seals blocks of a file from `first` on; `ends`: the last of them is the file's. (All others are full.)
pub(crate) fn seal_part(key: &[u8; 32], of: Of, first: u32, mut before: [u8; TAG], body: &[u8], ends: bool) -> Result<Vec<u8>> {
    let count = body.len().div_ceil(BODY).max(1);
    if u32::try_from(count).ok().and_then(|c| first.checked_add(c)).is_none() { return Err(FsError::TooLarge); }
    let mut out = Vec::with_capacity(body.len() + count * OVERHEAD);
    for i in 0..count {
        let part = &body[(i * BODY).min(body.len())..((i + 1) * BODY).min(body.len())];
        let b = aead::seal(key, &aad(of, first + i as u32, ends && i + 1 == count, &before), part);
        before = tag_of(&b)?;
        out.extend_from_slice(&b);
    }
    Ok(out)
}

/// Opens the end of a file from block `first` on.
pub(crate) fn open(key: &[u8; 32], of: Of, first: u32, before: [u8; TAG], stored: &[u8]) -> Result<Vec<u8>> {
    open_part(key, of, first, before, stored, true)
}

/// Opens blocks of a file from `first` on; `ends`: the last of them is the file's.
pub(crate) fn open_part(key: &[u8; 32], of: Of, first: u32, mut before: [u8; TAG], stored: &[u8], ends: bool) -> Result<Vec<u8>> {
    if stored.is_empty() { return Err(FsError::Corrupt); }
    let count = stored.len().div_ceil(BLOCK);
    let mut out = Vec::with_capacity(stored.len());
    for (i, b) in stored.chunks(BLOCK).enumerate() {
        out.extend(aead::open(key, &aad(of, first + i as u32, ends && i + 1 == count, &before), b).ok_or(FsError::Corrupt)?);
        before = tag_of(b)?;
    }
    Ok(out)
}
