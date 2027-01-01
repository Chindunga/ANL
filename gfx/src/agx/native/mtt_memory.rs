//! Offline validation of a trusted MTT P2P v1.0 page-table snapshot.
//!
//! Reference: MooreThreads/mtgdrcopy, pinned in docs/NATIVE-GPU-VENDORS.md.
//! This is not a Linux ABI binding, P2P driver, memory mapper or permission
//! check. No raw pointer is dereferenced and no device addresses are returned.
//! Only a privileged host adapter may supply an already pinned snapshot and
//! an independently authorized CPU physical aperture. The caller must keep
//! the real pin alive and independently validate ownership, CPU cache
//! attributes, revocation, IOMMU and DMA safety. This does not prove that
//! the page table came from a GPU, or that a GPU can submit commands.
use alloc::vec::Vec;

pub const VERSION_1_0: u32 = 1 << 16;
const HOST_PAGE: u64 = 4096;
pub const MAX_BYTES: u64 = 256 << 20;
const VA_END: u64 = 1 << 47;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Version, PageSize, Range, Count, Aperture, Aliased, Allocation }

/// Trusted CPU-address window reserved for this specific pinned allocation.
/// Not an app-provided BAR, and not inferred by PCI discovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aperture { pub base: u64, pub bytes: u64 }

/// A summary deliberately excluding CPU physical addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub page_bytes: u32,
    pub page_count: u32,
    pub mapped_bytes: u64,
    /// Consecutive CPU physical runs in the supplied GPU virtual page order.
    pub contiguous_runs: u32,
}

fn supported_page_size(bytes: u32) -> bool {
    matches!(bytes, 4096 | 16384 | 65536 | 262144 | 2097152)
}

/// Validate a normalized, exact whole-page pin result. The vendor interface
/// supports requests that may need rounding; a future host adapter must do
/// that separately, prior to calling this narrow validator. The declared
/// count must exactly match the slice and requested extent. Only v1.0 is
/// accepted; no later minor revision is inferred compatible.
pub fn inspect(version: u32, page_bytes: u32, gpu_va: u64, bytes: u64,
               declared_count: u32, cpu_pages: &[u64], aperture: Aperture)
    -> Result<Summary, Error>
{
    if version != VERSION_1_0 { return Err(Error::Version); }
    if !supported_page_size(page_bytes) { return Err(Error::PageSize); }
    let page = u64::from(page_bytes);
    if gpu_va == 0 || gpu_va % page != 0 || bytes == 0 || bytes > MAX_BYTES ||
        bytes % page != 0 || gpu_va.checked_add(bytes).is_none_or(|end| end > VA_END) {
        return Err(Error::Range);
    }
    if u64::from(declared_count) != bytes / page || cpu_pages.len() != declared_count as usize {
        return Err(Error::Count);
    }
    if aperture.base == 0 || aperture.base % HOST_PAGE != 0 || aperture.bytes == 0 ||
        aperture.bytes % HOST_PAGE != 0 {
        return Err(Error::Aperture);
    }
    let end = aperture.base.checked_add(aperture.bytes).ok_or(Error::Aperture)?;
    // Limit CPU aperture to the generic x86-64 52-bit physical-address
    // encoding envelope. The real platform may have a lower address limit.
    if end > (1u64 << 52) { return Err(Error::Aperture); }
    let mut sorted = Vec::new();
    sorted.try_reserve_exact(cpu_pages.len()).map_err(|_| Error::Allocation)?;
    let mut previous_end = None;
    let mut runs = 0;
    for &address in cpu_pages {
        let next = address.checked_add(page).ok_or(Error::Aperture)?;
        if address < aperture.base || address % HOST_PAGE != 0 || next > end {
            return Err(Error::Aperture);
        }
        if previous_end != Some(address) { runs += 1; }
        previous_end = Some(next);
        sorted.push(address);
    }
    // Sort a bounded scratch copy, not caller metadata. Test interval
    // overlap, not merely equal bases; CPU page granularity can be smaller
    // than the device's page granularity.
    sorted.sort_unstable();
    if sorted.windows(2).any(|p| p[0] + page > p[1]) { return Err(Error::Aliased); }
    Ok(Summary { page_bytes, page_count: declared_count, mapped_bytes: bytes, contiguous_runs: runs })
}

#[cfg(test)]
mod tests {
    use super::*;

    const AP: Aperture = Aperture { base: 0x1_0000_0000, bytes: 64 << 20 };

    #[test]
    fn each_documented_page_size_and_order_preserved() {
        for page in [4096u32, 16384, 65536, 262144, 2097152] {
            let p = u64::from(page);
            let a = AP.base;
            let pages = [a, a + p, a + 3 * p];
            assert_eq!(inspect(VERSION_1_0, page, 0x4000_0000, 3 * p, 3, &pages, AP),
                Ok(Summary { page_bytes: page, page_count: 3, mapped_bytes: 3 * p, contiguous_runs: 2 }));
            assert_eq!(inspect(VERSION_1_0, page, 0x4000_0000, 3 * p, 3, &[pages[2], pages[0], pages[1]], AP).unwrap().contiguous_runs, 2);
        }
    }

    #[test]
    fn rejects_invalid_envelope_and_counts() {
        let p = [AP.base];
        for v in [0, VERSION_1_0 + 1, 2 << 16] {
            assert_eq!(inspect(v, 4096, 0x1000, 4096, 1, &p, AP), Err(Error::Version));
        }
        for size in [0, 8192, 32768, u32::MAX] {
            assert_eq!(inspect(VERSION_1_0, size, 0x1000, 4096, 1, &p, AP), Err(Error::PageSize));
        }
        for (va, len) in [(0, 4096), (0x1001, 4096), (0x1000, 0), (0x1000, 4097),
                          (0x1000, MAX_BYTES + 4096), (VA_END, 4096), (u64::MAX, 4096)] {
            assert_eq!(inspect(VERSION_1_0, 4096, va, len, 1, &p, AP), Err(Error::Range));
        }
        for (count, pages) in [(0, &p[..]), (2, &p[..]), (1, &p[..0])] {
            assert_eq!(inspect(VERSION_1_0, 4096, 0x1000, 4096, count, pages, AP), Err(Error::Count));
        }
    }

    #[test]
    fn rejects_partial_overlap_and_outside_aperture() {
        let a = AP.base;
        for pages in [[a, a], [a, a + 4096], [a + 4096, a]] {
            assert_eq!(inspect(VERSION_1_0, 65536, 0x10000, 131072, 2, &pages, AP), Err(Error::Aliased));
        }
        for address in [a - 4096, a + 1, a + AP.bytes - 4096, a + AP.bytes, u64::MAX] {
            assert_eq!(inspect(VERSION_1_0, 65536, 0x10000, 65536, 1, &[address], AP), Err(Error::Aperture));
        }
        for window in [Aperture { base: 0, bytes: 4096 }, Aperture { base: a, bytes: 0 },
                       Aperture { base: a + 1, bytes: 4096 }, Aperture { base: u64::MAX - 4095, bytes: 4096 },
                       Aperture { base: (1 << 52) - 4096, bytes: 8192 }] {
            assert_eq!(inspect(VERSION_1_0, 4096, 0x1000, 4096, 1, &[a], window), Err(Error::Aperture));
        }
        // Device-size alignment is not inferred for the CPU physical base.
        assert!(inspect(VERSION_1_0, 65536, 0x10000, 65536, 1, &[a + 4096], AP).is_ok());
    }
}
