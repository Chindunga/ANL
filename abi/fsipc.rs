//! The kernel and the file-system service (`fsd`).
//!
//! The parsers for disks the system did not make (FAT12/16/32, exFAT, ext2/3/4, NTFS, ISO 9660, APFS) run in
//! `fsd`: one process per mounted volume, under the file-system account, with a system-call filter that leaves
//! it the console, memory and messages. It has no device: every sector it reads or writes goes through the
//! kernel, which checks that it lies inside the volume's partition. A volume crafted to break a parser ends
//! that volume's `fsd`; the kernel reports a device error for the call and starts it again for the next one.
//!
//! AuraFS (the system's own format, and the encrypted volumes whose keys must stay in the kernel) is not served
//! here.
//!
//! Start-up: the kernel starts `fsd` and sends [`MSG_START`]: the partition's size in sectors (u64), flags
//! ([`START_RO`]), which volume of the container to serve (APFS holds several), and the file-system name as
//! `vfs::part::identify` gives it. `fsd` maps the control block [`Ctl`] and its buffers, fills in their
//! addresses, sets `magic`, prints `fsd: ctl <hex address>` once, mounts the volume (reading through the
//! kernel) and sets `state` to [`STATE_MOUNTED`] or [`STATE_FAILED`].
//!
//! Each field is written by one side only. `fsd` asks for one sector transfer at a time (`io_*`) and the kernel
//! answers it whenever it waits for `fsd`; the kernel makes one request at a time (`req_*`). An answer longer
//! than [`RESP_MAX`] stays in `fsd`; the kernel fetches the rest with [`OP_MORE`]. Data to write is sent ahead
//! in pieces with [`OP_PUT`].
//!
//! Files of any length are held open and read in parts ([`OP_HOLD`], [`OP_PART`], [`OP_RELEASE`]), and come in parts
//! ([`OP_BEGIN`], [`OP_FILL`], [`OP_FINISH`], [`OP_ABANDON`]); neither is ever whole in `fsd`. Their numbers are below
//! 2^30 and mean something to this `fsd` only: the kernel puts how often it started one in front.

extern crate alloc;
use aurafs::FsError;

pub const MAGIC: u32 = 0x3144_5346; // "FSD1"
pub const VERSION: u32 = 2;

pub const MSG_START: u8 = 1;
pub const MSG_WAKE: u8 = 2;
pub const START_RO: u8 = 1;

/// Sectors of 512 bytes in one transfer.
pub const IO_MAX: usize = 128 << 10;
/// Request payload (paths, a piece of data to write) and one piece of an answer.
pub const REQ_MAX: usize = 256 << 10;
pub const RESP_MAX: usize = 256 << 10;
/// Largest file `fsd` reads or writes whole (`OP_READ`, `OP_WRITE`).
pub const FILE_MAX: usize = 24 << 20;
pub const TEXT: usize = 128;

pub const STATE_STARTING: u32 = 0;
pub const STATE_MOUNTED: u32 = 1;
pub const STATE_FAILED: u32 = 2;

/// Sector transfers (`io_op`).
pub const IO_READ: u32 = 1;
pub const IO_WRITE: u32 = 2;
pub const IO_FLUSH: u32 = 3;
pub const IO_DISCARD: u32 = 4;

/// Requests (`req_op`). Paths are the payload; `OP_RENAME` takes two, separated by a zero byte.
pub const OP_LIST: u32 = 1; // answer: entries (see `put_entry`)
pub const OP_STAT: u32 = 2; // answer: one entry
pub const OP_READ: u32 = 3; // answer: the file
pub const OP_PUT: u32 = 4; // payload: the next piece of data for OP_WRITE; a = its offset (0 starts afresh)
pub const OP_WRITE: u32 = 5; // payload: path; a = 1 to append. Writes the data sent with OP_PUT; b = its length
pub const OP_MKDIR: u32 = 6;
pub const OP_REMOVE: u32 = 7;
pub const OP_RENAME: u32 = 8;
pub const OP_SYNC: u32 = 9; // a: 1 after a change, 0 to close the volume too
pub const OP_CHECK: u32 = 10; // answer: problems, one a line
pub const OP_REPAIR: u32 = 11; // answer: changes, one a line
pub const OP_CLOCK: u32 = 12; // a = seconds since 1970; minutes the local clocks are ahead of UTC (i32)
pub const OP_MORE: u32 = 13; // a = offset into the last long answer
pub const OP_TRIM: u32 = 14; // answer: free blocks discarded, then ranges (two u64, little-endian)
pub const OP_HOLD: u32 = 15; // payload: path. Answer: the held file's number (u32) and size (u64)
pub const OP_PART: u32 = 16; // a = offset; payload: number, how many bytes (two u32), at most RESP_MAX. Answer: them, fewer at the end
pub const OP_RELEASE: u32 = 17; // a = number
pub const OP_BEGIN: u32 = 18; // a = how long it will be, or 0; payload: path. Answer: the coming file's number (u32)
pub const OP_FILL: u32 = 19; // a = number; payload: the next bytes. After an error the file is gone
pub const OP_FINISH: u32 = 20; // a = number; payload: path
pub const OP_ABANDON: u32 = 21; // a = number
/// Numbers of files are below this.
pub const ID_MAX: u32 = 1 << 30;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Ctl {
    pub magic: u32,
    pub version: u32,
    // ---- fsd: state, the volume, buffers
    pub state: u32,
    pub vol_count: u32,
    pub serial: u32,
    pub read_only: u32,
    pub total: u64,
    pub free: u64,
    pub fs_name: [u8; 16],
    pub label: [u8; TEXT],
    pub error: [u8; TEXT],
    pub io_addr: u64,
    pub req_addr: u64,
    pub resp_addr: u64,
    // ---- fsd: one sector transfer
    pub io_seq: u32,
    pub io_op: u32,
    pub io_lba: u64,
    pub io_count: u64,
    // ---- kernel: its answer
    pub io_ack: u32,
    pub io_status: u32,
    // ---- kernel: one request
    pub req_seq: u32,
    pub req_op: u32,
    pub req_len: u32,
    pub req_pad: u32,
    pub req_a: u64,
    pub req_b: u64,
    // ---- fsd: the answer to `resp_seq`: status 0 or an error code, the bytes in this piece, the whole length
    pub resp_seq: u32,
    pub resp_status: u32,
    pub resp_len: u32,
    pub resp_pad: u32,
    pub resp_total: u64,
}

/// Errors in the order of their codes (code = index + 1).
pub const ERRORS: [FsError; 18] = [
    FsError::Io, FsError::BadMagic, FsError::Corrupt, FsError::NotFound, FsError::Exists, FsError::NotDir, FsError::IsDir,
    FsError::NotEmpty, FsError::NoSpace, FsError::Denied, FsError::InvalidName, FsError::TooLarge, FsError::Busy, FsError::Locked,
    FsError::ReadOnly, FsError::Unsupported, FsError::Quota, FsError::NoMemory,
];
pub fn err_code(e: FsError) -> u32 { ERRORS.iter().position(|x| *x == e).map_or(1, |i| i as u32 + 1) }
/// The error for a code; anything unknown is a device error.
pub fn code_err(c: u32) -> FsError { ERRORS.get((c as usize).wrapping_sub(1)).copied().unwrap_or(FsError::Io) }

/// One directory entry: dir (1 byte), size (8), modification time (8), name length (2), name (UTF-8).
pub fn put_entry(out: &mut alloc::vec::Vec<u8>, name: &str, dir: bool, size: u64, mtime: u64) -> Result<(), FsError> {
    // Never truncate a name into another valid pathname, or cut a UTF-8 character.
    if name.len() > 1024 { return Err(FsError::InvalidName); }
    let n = name.as_bytes();
    out.try_reserve(19 + n.len()).map_err(|_| FsError::NoMemory)?;
    out.push(dir as u8);
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&mtime.to_le_bytes());
    out.extend_from_slice(&(n.len() as u16).to_le_bytes());
    out.extend_from_slice(n);
    Ok(())
}

/// The next entry at `*at`: (name bytes, dir, size, mtime). None at the end or if the bytes are cut short.
pub fn take_entry<'a>(b: &'a [u8], at: &mut usize) -> Option<(&'a [u8], bool, u64, u64)> {
    let start = at.checked_add(19)?;
    let h = b.get(*at..start)?;
    let len = u16::from_le_bytes([h[17], h[18]]) as usize;
    if len > 1024 || h[0] > 1 { return None; }
    let end = start.checked_add(len)?;
    let name = b.get(start..end)?;
    let e = (name, h[0] != 0, u64::from_le_bytes(h[1..9].try_into().ok()?), u64::from_le_bytes(h[9..17].try_into().ok()?));
    *at = end;
    Some(e)
}

/// Sector bounds are independent of any metadata asserted by the filesystem daemon.
pub fn valid_sector_span(lba: u64, count: u64, sectors: u64, discard: bool) -> bool {
    count != 0 && (discard || count <= (IO_MAX / 512) as u64) &&
        lba.checked_add(count).is_some_and(|end| end <= sectors)
}

/// No data-modifying sector operation is authorized by a read or listing request.
pub fn may_write(op: u32) -> bool {
    matches!(op, OP_WRITE | OP_MKDIR | OP_REMOVE | OP_RENAME | OP_SYNC | OP_REPAIR | OP_TRIM |
        OP_BEGIN | OP_FILL | OP_FINISH | OP_ABANDON)
}

/// OP_MORE and OP_PUT only transfer data already in memory; even reads are unexpected.
pub fn may_io(op: u32) -> bool { !matches!(op, OP_MORE | OP_PUT) }

/// A successful answer has one canonical extent. Reject tiny chunks, overlong responses,
/// inconsistent totals and arithmetic overflow instead of silently truncating them.
pub fn valid_response(total: u64, offset: u64, len: u32, max: u64) -> bool {
    total <= max && offset <= total && u64::from(len) == (total - offset).min(RESP_MAX as u64)
}

pub fn response_max(op: u32) -> u64 {
    match op {
        OP_STAT => 19 + 1024,
        OP_READ => FILE_MAX as u64,
        OP_HOLD => 12,
        OP_BEGIN => 4,
        OP_PART => RESP_MAX as u64,
        OP_TRIM => 16,
        OP_LIST | OP_CHECK | OP_REPAIR | OP_MORE => 2 * FILE_MAX as u64,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hostile_sector_and_response_extents_are_rejected() {
        assert!(!valid_sector_span(0, 0, 100, false));
        assert!(!valid_sector_span(u64::MAX, 2, u64::MAX, true));
        assert!(!valid_sector_span(0, 1000, 1000, false));
        assert!(valid_sector_span(0, 1000, 1000, true));
        assert!(!may_write(OP_LIST) && !may_write(OP_READ) && !may_write(OP_RELEASE) && may_write(OP_REPAIR));
        assert!(!may_io(OP_MORE) && !may_io(OP_PUT));
        let max = 2 * FILE_MAX as u64;
        assert!(valid_response(4, 0, 4, max));
        assert!(valid_response(RESP_MAX as u64 + 1, 0, RESP_MAX as u32, max));
        assert!(valid_response(RESP_MAX as u64 + 1, RESP_MAX as u64, 1, max));
        assert!(!valid_response(RESP_MAX as u64 + 1, 0, 1, max));
        assert!(!valid_response(1, u64::MAX, 1, max));
        assert!(!valid_response(max + 1, 0, RESP_MAX as u32, max));
        assert!(!valid_response(0, 0, 1, max));
        let mut at = usize::MAX;
        assert!(take_entry(&[], &mut at).is_none());
        let mut bytes = alloc::vec::Vec::new();
        put_entry(&mut bytes, "safe", true, 1, 2).unwrap();
        at = 0;
        assert_eq!(take_entry(&bytes, &mut at), Some((&b"safe"[..], true, 1, 2)));
        bytes[0] = 2;
        assert!(take_entry(&bytes, &mut 0).is_none());
    }
}

/// A text field: the bytes up to the first zero.
pub fn text(b: &[u8]) -> &str {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    core::str::from_utf8(&b[..n]).unwrap_or("")
}
pub fn set_text(b: &mut [u8], s: &str) {
    b.fill(0);
    let mut n = s.len().min(b.len() - 1);
    while !s.is_char_boundary(n) { n -= 1; }
    b[..n].copy_from_slice(&s.as_bytes()[..n]);
}
