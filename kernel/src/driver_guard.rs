//! Small, host-testable predicates for resources published by a device or its driver.
pub type Bar = (u64, u64, bool);
pub type Hole = (u8, u64, u64);
pub const BAR_WINDOW: u64 = 256 << 20;
// The identity-mapped MMIO aperture must not collide with the private user PML4 slot.
const MMIO_LIMIT: u64 = 128 << 39;
const PAGE: u64 = 4096;

pub const fn valid_bdf(dev: u8, function: u8) -> bool { dev < 32 && function < 8 }

fn mmio_range(base: u64, len: u64) -> bool {
    base != 0 && len != 0 && base.checked_add(len).is_some_and(|end| end <= MMIO_LIMIT)
}

/// Only whole pages of a BAR are safe to expose to ring 3: rounding could give it a neighbour's registers.
pub fn user_bar((base, len, mem): Bar) -> bool {
    mem && mmio_range(base, len) && base % PAGE == 0 && len % PAGE == 0 && len <= BAR_WINDOW
}

/// Validate both MSI-X regions even when the kernel chooses MSI or polling instead.
/// A malformed capability is not evidence that every BAR page is safe to map.
pub fn msix_layout(bars: &[Bar; 6], table: u32, pending: u32, count: u64) -> Option<[Hole; 2]> {
    if !(1..=2048).contains(&count) { return None; }
    let region = |reg: u32, len: u64| {
        let i = (reg & 7) as usize;
        let off = u64::from(reg & !7);
        let &(base, size, mem) = bars.get(i)?;
        (mem && mmio_range(base, size) && off.checked_add(len).is_some_and(|end| end <= size))
            .then_some((i as u8, off, len))
    };
    let (t, p) = (region(table, count * 16)?, region(pending, count.div_ceil(64) * 8)?);
    if t.0 == p.0 && t.1 < p.1 + p.2 && p.1 < t.1 + t.2 { return None; }
    Some([t, p])
}

/// Capability registers live in the 256-byte configuration header, not the next device's header.
pub fn cap_fits(at: u8, bytes: u16) -> bool {
    at >= 0x40 && at % 4 == 0 && u16::from(at).checked_add(bytes).is_some_and(|end| end <= 256)
}

/// Disk identity available in the mailbox ABI. A changed index, port or geometry is not the old disk.
pub fn same_disk(expected: (u32, u64, u32, [u8; 20]), reported: (u32, u64, u32, [u8; 20])) -> bool {
    expected == reported
}

/// A tick deadline still expires if CPU 0 cannot advance ticks. Until TSC calibration,
/// the finite polling budget is the last resort; it is not a calibrated duration.
pub fn wait_expired(elapsed_ticks: u64, elapsed_cycles: u64, cycles_per_us: u64, limit_ticks: u64, polls: u64) -> bool {
    elapsed_ticks >= limit_ticks ||
        if cycles_per_us != 0 { elapsed_cycles / cycles_per_us >= limit_ticks.saturating_mul(10_000) }
        else { polls >= 1 << 22 }
}

/// An offset into an untrusted address range must not wrap or leave the permitted
/// window. Validate the base too: a hostile offset cannot turn a kernel address
/// into a user address. The returned start and its entire length are in bounds.
pub fn checked_span(base: u64, offset: u64, len: u64, low: u64, high: u64) -> Option<u64> {
    if !(low..high).contains(&base) { return None; }
    let start = base.checked_add(offset)?;
    (start < high && start.checked_add(len).is_some_and(|end| end <= high)).then_some(start)
}

#[cfg(test)]
mod tests {
    #[test]
    fn service_buffers_cannot_wrap_or_cross_the_user_window() {
        let (lo, hi) = (0x4000, 0x8000);
        assert_eq!(checked_span(lo, 8, 4, lo, hi), Some(lo + 8));
        assert_eq!(checked_span(hi - 4, 0, 4, lo, hi), Some(hi - 4));
        assert_eq!(checked_span(hi - 4, 0, 5, lo, hi), None);
        assert_eq!(checked_span(lo, hi - lo, 0, lo, hi), None);
        assert_eq!(checked_span(0, lo, 4, lo, hi), None);
        assert_eq!(checked_span(u64::MAX, lo + 1, 4, lo, hi), None);
        assert_eq!(checked_span(lo, u64::MAX, 4, lo, hi), None);
        assert_eq!(checked_span(lo, 0, u64::MAX, lo, hi), None);
    }
    use super::*;
    #[test]
    fn synthetic_legacy_addresses_never_reach_pci() {
        assert!(valid_bdf(31, 7));
        assert!(!valid_bdf(32, 0));
        assert!(!valid_bdf(0xfe, 0));
        assert!(!valid_bdf(0, 8));
    }
    #[test]
    fn no_partial_or_wrapping_bar_can_be_mapped() {
        assert!(user_bar((0x10000000, PAGE, true)));
        assert!(user_bar((0x10000000, BAR_WINDOW, true)));
        assert!(!user_bar((0x10000080, 128, true)));
        assert!(!user_bar((0x10000000, 128, true)));
        assert!(!user_bar((0x10000000, BAR_WINDOW + PAGE, true)));
        assert!(!user_bar((u64::MAX - PAGE + 1, PAGE, true)));
        assert!(!user_bar((MMIO_LIMIT, PAGE, true)));
        assert!(!user_bar((0x1000, PAGE, false)));
    }
    #[test]
    fn both_msix_apertures_must_be_within_memory_bars() {
        let mut bars = [(0, 0, false); 6];
        bars[1] = (0x10000000, 0x4000, true);
        assert_eq!(msix_layout(&bars, 0x1001, 0x2001, 64), Some([(1, 0x1000, 1024), (1, 0x2000, 8)]));
        assert!(msix_layout(&bars, 0x3ff9, 0x2001, 64).is_none());
        assert!(msix_layout(&bars, 0x1001, 0x4001, 64).is_none());
        assert!(msix_layout(&bars, 0x1001, 0x1101, 64).is_none());
        assert!(msix_layout(&bars, 0x1001, 7, 64).is_none());
        assert!(msix_layout(&bars, 0x1001, 0x2001, 2049).is_none());
        assert!(cap_fits(0xf4, 12));
        assert!(!cap_fits(0xf8, 12));
        assert!(!cap_fits(0xfc, 24));
    }
    #[test]
    fn deadlines_do_not_depend_only_on_cpu_zero_ticks() {
        assert!(wait_expired(10, 0, 0, 10, 0));
        assert!(!wait_expired(0, 199_999, 2, 10, 0));
        assert!(wait_expired(0, 200_000, 2, 10, 0));
        assert!(wait_expired(0, 0, 0, 10, 1 << 22));
    }
    #[test]
    fn a_reordered_or_changed_disk_is_not_the_mounted_disk() {
        let original = (2, 8192, 512, [1; 20]);
        assert!(same_disk(original, original));
        assert!(!same_disk(original, (3, 8192, 512, [1; 20])));
        assert!(!same_disk(original, (2, 8193, 512, [1; 20])));
        assert!(!same_disk(original, (2, 8192, 4096, [1; 20])));
        assert!(!same_disk(original, (2, 8192, 512, [2; 20])));
    }
}
