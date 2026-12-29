//! A queued spawn request must name the same channel endpoint at commit time,
//! not merely the handle number (which another thread could have reused).
pub const fn encode(handle: u32, channel: u32, side: u8) -> u64 {
    (channel as u64) << 32 | (side as u64) << 31 | handle as u64
}
pub const fn decode(ticket: u64) -> (u32, u32, u8) {
    ((ticket as u32) & 0x7fff_ffff, (ticket >> 32) as u32, ((ticket >> 31) & 1) as u8)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reused_handle_is_not_the_same_ticket() {
        let old = encode(4, 123, 1);
        assert_eq!(decode(old), (4, 123, 1));
        assert_ne!(old, encode(4, 124, 1));
        assert_ne!(old, encode(4, 123, 0));
    }
}
