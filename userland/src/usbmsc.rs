//! The two wrappers of USB mass storage's Bulk-Only Transport (class revision 1.0): the command block that goes to
//! the stick before the data, and the status that comes back after it. Plain `core`, so the fuzz crate includes it.

/// Bytes of a command block wrapper and of a command status wrapper.
pub const CBW: usize = 31;
pub const CSW: usize = 13;

/// The wrapper for SCSI command `cb` (at most 16 bytes) that moves `len` bytes, from the stick when `input`.
pub fn cbw(tag: u32, len: u32, input: bool, cb: &[u8]) -> [u8; CBW] {
    let mut b = [0u8; CBW];
    let n = cb.len().min(16);
    b[..4].copy_from_slice(b"USBC");
    b[4..8].copy_from_slice(&tag.to_le_bytes());
    b[8..12].copy_from_slice(&len.to_le_bytes());
    b[12] = if input { 0x80 } else { 0 };
    b[14] = n as u8;
    b[15..15 + n].copy_from_slice(&cb[..n]);
    b
}

/// How a command ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    /// Done; so many of the bytes asked for were not moved.
    Good(u32),
    /// The stick refused the command (the reason is in its sense data).
    Failed,
    /// The stick and the driver no longer agree on where they are: reset recovery (5.3.4) is due.
    Lost,
}

/// Reads the status wrapper `b`, the bytes that came. One that is short, or is not this command's, is `Lost`
/// (6.3): whatever its status byte says, it says nothing about this command.
pub fn csw(b: &[u8], tag: u32) -> Status {
    let word = |i: usize| b.get(i..i + 4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
    if b.len() != CSW || b[..4] != *b"USBS" || word(4) != Some(tag) { return Status::Lost; }
    match b[12] { 0 => Status::Good(word(8).unwrap_or(0)), 1 => Status::Failed, _ => Status::Lost }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(tag: u32, residue: u32, status: u8) -> [u8; CSW] {
        let mut b = [0; CSW];
        b[..4].copy_from_slice(b"USBS");
        b[4..8].copy_from_slice(&tag.to_le_bytes());
        b[8..12].copy_from_slice(&residue.to_le_bytes());
        b[12] = status;
        b
    }

    #[test]
    fn only_this_commands_status_counts() {
        assert_eq!(csw(&answer(7, 0, 0), 7), Status::Good(0));
        assert_eq!(csw(&answer(7, 512, 0), 7), Status::Good(512));
        assert_eq!(csw(&answer(7, 0, 1), 7), Status::Failed);
        assert_eq!(csw(&answer(7, 0, 2), 7), Status::Lost);
        assert_eq!(csw(&answer(6, 0, 0), 7), Status::Lost, "the one before");
        assert_eq!(csw(&[0; CSW], 0), Status::Lost, "nothing was written");
        for n in 0..CSW { assert_eq!(csw(&answer(7, 0, 0)[..n], 7), Status::Lost); }
    }

    #[test]
    fn command_wrapper() {
        let b = cbw(0x0102_0304, 4096, true, &[0x28, 0, 0, 0, 0, 9, 0, 0, 8, 0]);
        assert_eq!((&b[..4], &b[4..8], &b[8..12], b[12], b[13], b[14]), (&b"USBC"[..], &[4, 3, 2, 1][..], &[0, 16, 0, 0][..], 0x80, 0, 10));
        assert_eq!((b[15], b[20], b[25]), (0x28, 9, 0));
        assert_eq!(cbw(1, 0, false, &[0xFF; 20])[14], 16);
    }
}
