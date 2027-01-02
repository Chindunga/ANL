//! Virtio-GPU single-outstanding-command completion checks, independent of DMA.
//! Protocol: OASIS VIRTIO 1.3, section 5.7.6 (control queue and fencing).
pub const FENCE: u32 = 1;
pub const HEADER: u32 = 24;
pub const PAGE: u32 = 4096;

pub fn valid_lengths(request: u32, response: u32) -> bool {
    (HEADER..=PAGE).contains(&request) && (HEADER..=PAGE).contains(&response)
}

/// We only ever submit descriptor head 0, with exactly one chain outstanding.
pub fn valid_used(seen: u16, device_index: u16, id: u32, written: u32, capacity: u32) -> bool {
    device_index == seen.wrapping_add(1) && id == 0 && (HEADER..=capacity).contains(&written)
}

/// Errors only carry a header. Success with a payload must cover all bytes
/// the caller will read. An expected fence must be echoed by the device.
pub fn valid_response(ty: u32, written: u32, capacity: u32, flags: u32, fence: u64, expected: Option<u64>) -> bool {
    if expected.is_some_and(|id| flags & FENCE == 0 || fence != id) { return false; }
    match ty {
        0x1100 => written == HEADER,
        0x1101..=0x1104 => written == capacity,
        0x1200..=0x1205 => written == HEADER,
        _ => false,
    }
}

/// Single-segment attachments remain live until device reset. Merge aliases
/// before counting bytes. No address leaves this driver. If the fixed ledger
/// fills or encounters an unsupported range, suppress the total until reset.
#[derive(Default)]
pub struct Backing {
    ranges: [(u64, u64); 16],
    used: usize,
    unknown: bool,
}
impl Backing {
    pub fn attach(&mut self, start: u64, bytes: u32) {
        let Some(mut hi) = start.checked_add(u64::from(bytes)) else { self.unknown = true; return };
        if bytes == 0 || start == 0 { self.unknown = true; return; }
        let mut lo = start;
        let mut i = 0;
        while i < self.used {
            let (a, b) = self.ranges[i];
            if b < lo || hi < a { i += 1; continue; }
            lo = lo.min(a);
            hi = hi.max(b);
            self.used -= 1;
            self.ranges[i] = self.ranges[self.used];
        }
        if self.used == self.ranges.len() { self.unknown = true; return; }
        self.ranges[self.used] = (lo, hi);
        self.used += 1;
    }
    pub fn bytes(&self) -> Option<u64> {
        if self.unknown { return None; }
        self.ranges[..self.used].iter().try_fold(0u64, |n, &(a,b)| n.checked_add(b-a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_packet_and_only_its_dma_extent() {
        assert!(valid_lengths(24, 4096));
        for len in [0, 23, 4097, u32::MAX] { assert!(!valid_lengths(len, 24)); assert!(!valid_lengths(24, len)); }
        assert!(valid_used(u16::MAX, 0, 0, 24, 24));
        assert!(!valid_used(4, 4, 0, 24, 24));
        assert!(!valid_used(4, 6, 0, 24, 24));
        assert!(!valid_used(4, 5, 1, 24, 24));
        assert!(!valid_used(4, 5, 0, 23, 24));
        assert!(!valid_used(4, 5, 0, 25, 24));
    }
    #[test]
    fn payloads_and_fences_are_not_assumed_complete() {
        assert!(valid_response(0x1100, 24, 24, FENCE, 42, Some(42)));
        assert!(!valid_response(0x1100, 24, 24, 0, 42, Some(42)));
        assert!(!valid_response(0x1100, 24, 24, FENCE, 41, Some(42)));
        assert!(!valid_response(0x1101, 24, 408, 0, 0, None));
        assert!(valid_response(0x1101, 408, 408, 0, 0, None));
        assert!(valid_response(0x1200, 24, 408, 0, 0, None));
        assert!(!valid_response(0, 24, 24, 0, 0, None));
    }
}

#[cfg(test)]
mod accounting {
    use super::Backing;

    #[test]
    fn overlapping_and_bridged_attachments_count_once() {
        let mut b = Backing::default();
        b.attach(0x3000, 4096);
        b.attach(0x1000, 4096);
        b.attach(0x1000, 4096);
        assert_eq!(b.bytes(), Some(8192));
        b.attach(0x1800, 8192);
        assert_eq!(b.bytes(), Some(12288));
        b.attach(0x2000, 256);
        assert_eq!(b.bytes(), Some(12288));
    }

    #[test]
    fn bad_ranges_and_exhaustion_stay_unknown_until_reset() {
        let mut b = Backing::default();
        b.attach(u64::MAX, 2);
        b.attach(4096, 4096);
        assert_eq!(b.bytes(), None);
        b = Backing::default();
        assert_eq!(b.bytes(), Some(0));
        for i in 1..=17 { b.attach(i*8192, 4096); }
        assert_eq!(b.bytes(), None);
    }
}
