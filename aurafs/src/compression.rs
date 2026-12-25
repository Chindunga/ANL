use alloc::{vec, vec::Vec};
use crate::{crc32, FsError, Result, BLOCK};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Compression { #[default] None = 0, Lz4 = 1, Zstd = 2 }
impl Compression {
    pub(crate) fn from_byte(b: u8) -> Result<Self> {
        match b { 0 => Ok(Self::None), 1 => Ok(Self::Lz4), 2 => Ok(Self::Zstd), _ => Err(FsError::Corrupt) }
    }
}

// Bounded whole-file I/O is an existing AuraFS constraint. Do not let a
// compressed inode turn a small disk read into an unbounded heap allocation.
pub(crate) const MAX_LOGICAL: usize = 8 * 1024 * 1024;
const RAW: u16 = 0x8000;
pub(crate) const HEADER: usize = 6;
const ZSTD_WINDOW: u64 = 128 * 1024;
// Standard zstd magic, no content size/dictionary/checksum, 128 KiB window.
const ZSTD_PREFIX: [u8; 6] = [0x28, 0xb5, 0x2f, 0xfd, 0, 0x38];

fn zstd_chunk(payload: &[u8], decoded: usize) -> bool {
    if !payload.starts_with(&ZSTD_PREFIX) || payload.len() < 9 || payload[6] & 1 == 0 { return false; }
    let field = u32::from_le_bytes([payload[6], payload[7], payload[8], 0]);
    let size = (field >> 3) as usize;
    match (field >> 1) & 3 {
        0 => size == decoded && payload.len() == 9 + size,
        1 => size == decoded && payload.len() == 10,
        2 => size != 0 && size <= decoded && payload.len() == 9 + size,
        _ => false,
    }
}

pub(crate) fn pack(kind: Compression, data: &[u8]) -> Option<Vec<u8>> {
    if data.len() <= BLOCK || data.len() > MAX_LOGICAL || kind == Compression::None { return None; }
    let mut out = Vec::new();
    for chunk in data.chunks(BLOCK) {
        let encoded = match kind {
            Compression::Lz4 => lz4_flex::block::compress(chunk),
            Compression::Zstd => ruzstd::encoding::compress_to_vec(chunk, ruzstd::encoding::CompressionLevel::Fastest),
            Compression::None => unreachable!(),
        };
        let usable = encoded.len() < chunk.len() && (kind != Compression::Zstd || zstd_chunk(&encoded, chunk.len()));
        let (payload, flag) = if usable { (encoded.as_slice(), 0) } else { (chunk, RAW) };
        out.extend_from_slice(&(payload.len() as u16 | flag).to_le_bytes());
        out.extend_from_slice(&crc32(chunk).to_le_bytes());
        out.extend_from_slice(payload);
    }
    (out.len().div_ceil(BLOCK) < data.len().div_ceil(BLOCK)).then_some(out)
}

pub(crate) fn unpack(kind: Compression, bytes: &[u8], logical_len: usize) -> Result<Vec<u8>> {
    if kind == Compression::None || !(BLOCK + 1..=MAX_LOGICAL).contains(&logical_len)
        || bytes.len().div_ceil(BLOCK) >= logical_len.div_ceil(BLOCK) {
        return Err(FsError::Corrupt);
    }
    let mut out = vec![0; logical_len];
    let mut input = bytes;
    for chunk in out.chunks_mut(BLOCK) {
        let (piece, rest) = input.split_at_checked(piece_len(input)?).ok_or(FsError::Corrupt)?;
        unpack_piece(kind, piece, chunk)?;
        input = rest;
    }
    if !input.is_empty() { return Err(FsError::Corrupt); }
    Ok(out)
}

/// The stored length of the piece that begins with `head`, header included. A piece is one block of the file.
pub(crate) fn piece_len(head: &[u8]) -> Result<usize> {
    let h = head.get(..HEADER).ok_or(FsError::Corrupt)?;
    let stored = usize::from(u16::from_le_bytes([h[0], h[1]]) & !RAW);
    if stored == 0 || stored > BLOCK { return Err(FsError::Corrupt); }
    Ok(HEADER + stored)
}

/// Unpacks one whole `piece` into `chunk`, whose length it must have.
pub(crate) fn unpack_piece(kind: Compression, piece: &[u8], chunk: &mut [u8]) -> Result<()> {
    let (header, payload) = piece.split_at_checked(HEADER).ok_or(FsError::Corrupt)?;
    let stored = payload.len();
    if stored == 0 || stored > chunk.len() { return Err(FsError::Corrupt); }
    if u16::from_le_bytes([header[0], header[1]]) & RAW != 0 {
        if stored != chunk.len() { return Err(FsError::Corrupt); }
        chunk.copy_from_slice(payload);
    } else if stored >= chunk.len() {
        return Err(FsError::Corrupt);
    } else {
        match kind {
            Compression::Lz4 => {
                let size = lz4_flex::block::decompress_into(payload, chunk).map_err(|_| FsError::Corrupt)?;
                if size != chunk.len() { return Err(FsError::Corrupt); }
            }
            Compression::Zstd => {
                use ruzstd::io::Read;
                // Our encoder emits a single final zstd block per 4 KiB chunk. Reject concatenated or multi-block
                // input before decoding, and never allocate the advertised huge window.
                if !zstd_chunk(payload, chunk.len()) { return Err(FsError::Corrupt); }
                let mut decoder = ruzstd::decoding::StreamingDecoder::new_with_max_window_size(payload, ZSTD_WINDOW)
                    .map_err(|_| FsError::Corrupt)?;
                decoder.read_exact(chunk).map_err(|_| FsError::Corrupt)?;
                if decoder.read(&mut [0]).map_err(|_| FsError::Corrupt)? != 0 || !decoder.into_inner().is_empty() {
                    return Err(FsError::Corrupt);
                }
            }
            Compression::None => return Err(FsError::Corrupt),
        }
    }
    if crc32(chunk).to_le_bytes() != header[2..6] { return Err(FsError::Corrupt); }
    Ok(())
}
