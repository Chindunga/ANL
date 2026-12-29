//! Host-testable storage command checks for the ATA and USB brokers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtaStatus { Busy, Data, Complete, Failed }

/// Other ATA status bits are meaningful only after BSY clears.
/// A disconnected or floating bus must never count as a successful command.
pub fn ata_status(status: u8) -> AtaStatus {
    if status == 0 || status == 0xff { AtaStatus::Failed }
    else if status & 0x80 != 0 { AtaStatus::Busy }
    else if status & 0x21 != 0 { AtaStatus::Failed }
    else if status & 0x08 != 0 { AtaStatus::Data }
    else { AtaStatus::Complete }
}

/// The whole command must fit LBA28 and the actual disk.
pub fn ata_range(lba: u64, sectors: u64, capacity: u64) -> bool {
    sectors != 0 && lba.checked_add(sectors).is_some_and(|end| end <= capacity.min(1 << 28))
}

/// READ/WRITE(10) carries a 32-bit sector address; all eight sectors in each block must fit.
pub fn usb_range(lba: u64, blocks: u64, capacity: u64) -> bool {
    blocks != 0 && lba.checked_add(blocks).is_some_and(|end| end <= capacity && end <= (1u64 << 32) / 8)
}

/// Retry once for a transient failure or UNIT ATTENTION; two failures never mean success.
pub fn usb_flush(mut sync: impl FnMut() -> bool) -> bool { (0..2).any(|_| sync()) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ata_completion_refuses_errors_and_disconnected_bus() {
        assert_eq!(ata_status(0x50), AtaStatus::Complete);
        assert_eq!(ata_status(0x51), AtaStatus::Failed);
        assert_eq!(ata_status(0x70), AtaStatus::Failed);
        assert_eq!(ata_status(0), AtaStatus::Failed);
        assert_eq!(ata_status(0xff), AtaStatus::Failed);
        assert_eq!(ata_status(0x58), AtaStatus::Data);
        assert_eq!(ata_status(0x81), AtaStatus::Busy);
    }

    #[test]
    fn ata_range_checks_end_and_arithmetic() {
        let end = 1u64 << 28;
        assert!(ata_range(end - 8, 8, end + 1));
        assert!(!ata_range(end - 8, 16, end + 16));
        assert!(!ata_range(8, 8, 15));
        assert!(!ata_range(0, 0, 16));
        assert!(!ata_range(u64::MAX, 8, u64::MAX));
    }

    #[test]
    fn usb_range_checks_last_sector_without_wrapping() {
        let end = (1u64 << 32) / 8;
        assert!(usb_range(end - 1, 1, end));
        assert!(!usb_range(end - 1, 2, end + 1));
        assert!(!usb_range(1, 2, 2));
        assert!(!usb_range(u64::MAX, 2, u64::MAX));
    }

    #[test]
    fn usb_flush_requires_a_real_successful_acknowledgement() {
        let mut n = 0;
        assert!(!usb_flush(|| { n += 1; false }));
        assert_eq!(n, 2);
        n = 0;
        assert!(usb_flush(|| { n += 1; n == 2 }));
        assert_eq!(n, 2);
        n = 0;
        assert!(usb_flush(|| { n += 1; true }));
        assert_eq!(n, 1);
    }
}
