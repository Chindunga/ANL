//! Offline GPU virtual-memory leaf images for a fixed copy diagnostic.
//! Not an IOMMU, GPU page allocator, GPU VM manager or live mapping API.
//! All DMA addresses are supplied by a trusted requester-specific backend,
//! not CPU physical addresses or application inputs. Actual pinning,
//! IOMMU permissions, ownership/alias checks, caching, VM root selection,
//! TLB invalidation, and engine retirement must be established separately.
use alloc::vec::Vec;
use super::copy::{Access, Binding};
use super::probe::{Prepared, TransportInfo};

pub const PAGE: u64 = 4096;
pub const ENTRIES: usize = 512;
pub const WINDOW: u64 = PAGE * ENTRIES as u64;
const DMA_END: u64 = 1 << 48;
const VA_END: u64 = 1 << 47;
const INTEL_END: u64 = 1 << 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format { AmdGmc10System, IntelGen8Legacy32, NvidiaTuringV2 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role { Source, Destination, Fence, Pushbuffer }
impl Role {
    const fn bit(self) -> u8 {
        match self { Self::Source => 1, Self::Destination => 2, Self::Fence => 4, Self::Pushbuffer => 8 }
    }
    const fn read_only(self) -> bool { matches!(self, Self::Source | Self::Pushbuffer) }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Page {
    pub role: Role,
    pub gpu_va: u64,
    /// Address seen by the GPU's system-memory requester after IOMMU setup.
    pub dma_addr: u64,
    /// Unique pinned backing identity, not an address.
    pub backing_id: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Window, Role, Count, Address, Aliased, Format, Allocation, ImageSize }

/// A single 2 MiB window of 4 KiB leaves. Includes only profile-appropriate
/// fixed diagnostic roles; all other entries are zero (invalid).
/// Zero invalid entries are an offline representation: this does not
/// establish a hardware-specific fault/scratch-page/prefetch policy.
#[derive(Debug, PartialEq, Eq)]
pub struct Leaf {
    format: Format,
    base: u64,
    words: [u64; ENTRIES],
    pages: [Option<Page>; 4],
    reserved_dma: [Option<u64>; 2],
}
impl Leaf {
    pub const fn format(&self) -> Format { self.format }
    pub const fn base(&self) -> u64 { self.base }
    pub const fn words(&self) -> &[u64; ENTRIES] { &self.words }
    pub fn write_le(&self, out: &mut [u8]) -> Result<(), Error> { write_page(&self.words, out) }
}

fn valid_dma(addr: u64) -> bool {
    addr != 0 && addr % PAGE == 0 && addr.checked_add(PAGE).is_some_and(|end| end <= DMA_END)
}
fn role_mask(format: Format) -> u8 {
    match format {
        // AMD fence is virtual, the physical ring is not in this leaf.
        Format::AmdGmc10System => 7,
        // Intel BCS copy is PPGTT; its status is GGTT and ring is separate.
        Format::IntelGen8Legacy32 => 3,
        // NVIDIA C5B5 virtual copy, semaphore and C46F pushbuffer.
        Format::NvidiaTuringV2 => 15,
    }
}

/// Numeric wire encodings derived from the documented vendor formats.
/// AMD chooses system+snoop+UC and exact R/W bits (no execute).
/// Intel and NVIDIA do not have a write-only leaf in these formats;
/// destination/status leaves are read/write, not an assertion of write-only
/// enforcement. The real IOMMU/backend must enforce its applicable rights.
fn encode(format: Format, page: Page) -> u64 {
    let ro = page.role.read_only();
    match format {
        Format::AmdGmc10System => page.dma_addr | (3 << 48) | 7 |
            if ro { 1 << 5 } else { 1 << 6 },
        Format::IntelGen8Legacy32 => page.dma_addr | 1 | (1 << 3) | (1 << 4) |
            if ro { 0 } else { 1 << 1 },
        Format::NvidiaTuringV2 => (page.dma_addr >> 4) | (6 << 56) |
            1 | (2 << 1) | (1 << 3) | (1 << 7) | if ro { 1 << 6 } else { 0 },
    }
}

pub fn build(format: Format, base: u64, pages: &[Page]) -> Result<Leaf, Error> {
    let end_limit = if format == Format::IntelGen8Legacy32 { INTEL_END } else { VA_END };
    if base % WINDOW != 0 || base.checked_add(WINDOW).is_none_or(|end| end > end_limit) {
        return Err(Error::Window);
    }
    let required = role_mask(format);
    if pages.len() != required.count_ones() as usize { return Err(Error::Count); }
    let mut roles = 0;
    for (i, p) in pages.iter().enumerate() {
        let bit = p.role.bit();
        if required & bit == 0 || roles & bit != 0 { return Err(Error::Role); }
        roles |= bit;
        if !valid_dma(p.dma_addr) || p.backing_id == 0 || p.gpu_va == 0 ||
            p.gpu_va % PAGE != 0 || p.gpu_va < base ||
            p.gpu_va.checked_add(PAGE).is_none_or(|end| end > base + WINDOW) {
            return Err(Error::Address);
        }
        if pages[..i].iter().any(|other|
            other.gpu_va == p.gpu_va || other.dma_addr == p.dma_addr || other.backing_id == p.backing_id) {
            return Err(Error::Aliased);
        }
    }
    if roles != required { return Err(Error::Role); }
    let mut leaf = Leaf { format, base, words: [0; ENTRIES], pages: [None; 4], reserved_dma: [None; 2] };
    for (i, &page) in pages.iter().enumerate() {
        leaf.words[((page.gpu_va - base) / PAGE) as usize] = encode(format, page);
        leaf.pages[i] = Some(page);
    }
    Ok(leaf)
}

/// The real DMA addresses of the four private probe pages, as seen by the
/// requester. Direct-ring and Intel GGTT status pages are reserved against
/// aliasing even though they do not appear in this leaf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaPages { pub source: u64, pub destination: u64, pub fence: u64, pub commands: u64 }

/// Bridge the fixed broker lease description to this image builder. A
/// future backend must select the exact verified hardware format; this
/// function cannot infer GMC generation or channel MMU mode from PCI ID.
pub fn from_prepared(format: Format, base: u64, prepared: &Prepared, dma: DmaPages) -> Result<Leaf, Error> {
    if prepared.initial_word != 0 { return Err(Error::Address); }
    if format == Format::IntelGen8Legacy32 && prepared.fence.gpu_va >= INTEL_END {
        return Err(Error::Address);
    }
    if format == Format::NvidiaTuringV2 && prepared.commands.gpu_va >= (1 << 40) {
        return Err(Error::Address);
    }
    match (format, prepared.transport) {
        (Format::NvidiaTuringV2, TransportInfo::Turing { subchannel }) if subchannel < 8 => (),
        (Format::AmdGmc10System | Format::IntelGen8Legacy32, TransportInfo::Direct { .. }) => (),
        _ => return Err(Error::Format),
    }
    let records: [(Role, Binding, u64, Access); 4] = [
        (Role::Source, prepared.source, dma.source, Access::Read),
        (Role::Destination, prepared.destination, dma.destination, Access::Write),
        (Role::Fence, prepared.fence, dma.fence, Access::Write),
        (Role::Pushbuffer, prepared.commands, dma.commands, Access::Read),
    ];
    let mut pages = [Page { role: Role::Source, gpu_va: 0, dma_addr: 0, backing_id: 0 }; 4];
    for (i, (role, b, addr, access)) in records.into_iter().enumerate() {
        if b.bytes != PAGE || b.access != access || b.backing_id == 0 ||
            b.gpu_va == 0 || b.gpu_va % PAGE != 0 ||
            b.gpu_va.checked_add(PAGE).is_none_or(|end| end > VA_END) || !valid_dma(addr) {
            return Err(Error::Address);
        }
        if pages[..i].iter().any(|p| p.gpu_va == b.gpu_va || p.dma_addr == addr || p.backing_id == b.backing_id) {
            return Err(Error::Aliased);
        }
        pages[i] = Page { role, gpu_va: b.gpu_va, dma_addr: addr, backing_id: b.backing_id };
    }
    let n = role_mask(format).count_ones() as usize;
    let mut leaf = build(format, base, &pages[..n])?;
    for (slot, omitted) in leaf.reserved_dma.iter_mut().zip(&pages[n..]) {
        *slot = Some(omitted.dma_addr);
    }
    Ok(leaf)
}

fn write_page(words: &[u64; ENTRIES], out: &mut [u8]) -> Result<(), Error> {
    if out.len() != PAGE as usize { return Err(Error::ImageSize); }
    for (chunk, word) in out.chunks_exact_mut(8).zip(words) { chunk.copy_from_slice(&word.to_le_bytes()); }
    Ok(())
}

/// Intel Gen8 legacy 32-bit PPGTT: four register-resident PDP roots, each
/// naming a directory page. Exactly one directory entry points to the
/// supplied leaf. No GGTT status mapping or context/register image is built.
#[derive(Debug, PartialEq, Eq)]
pub struct Intel32 {
    roots: [u64; 4],
    leaf_dma: u64,
    directories: Vec<[u64; ENTRIES]>,
}
impl Intel32 {
    pub const fn roots(&self) -> [u64; 4] { self.roots }
    pub const fn leaf_dma(&self) -> u64 { self.leaf_dma }
    pub fn directories(&self) -> &[[u64; ENTRIES]] { &self.directories }
    pub fn write_directory_le(&self, index: usize, out: &mut [u8]) -> Result<(), Error> {
        write_page(self.directories.get(index).ok_or(Error::Address)?, out)
    }
}

fn validate_table_pages(leaf: &Leaf, pages: &[u64]) -> Result<(), Error> {
    for (i, &addr) in pages.iter().enumerate() {
        if !valid_dma(addr) { return Err(Error::Address); }
        if pages[..i].contains(&addr) || leaf.pages.iter().flatten().any(|p| p.dma_addr == addr) ||
            leaf.reserved_dma.contains(&Some(addr)) {
            return Err(Error::Aliased);
        }
    }
    Ok(())
}

fn blank_directories(count: usize) -> Result<Vec<[u64; ENTRIES]>, Error> {
    let mut directories = Vec::new();
    directories.try_reserve_exact(count).map_err(|_| Error::Allocation)?;
    for _ in 0..count { directories.push([0; ENTRIES]); }
    Ok(directories)
}

/// Separate page-table storage must be requester-owned, pinned and not
/// writable by clients. Equal DMA addresses are rejected here; physical
/// aliasing through different IOVAs remains the privileged backend's job.
pub fn intel32(leaf: &Leaf, roots: [u64; 4], leaf_dma: u64) -> Result<Intel32, Error> {
    if leaf.format != Format::IntelGen8Legacy32 { return Err(Error::Format); }
    let pages = [roots[0], roots[1], roots[2], roots[3], leaf_dma];
    validate_table_pages(leaf, &pages)?;
    let mut directories = blank_directories(4)?;
    let root_index = (leaf.base >> 30) as usize;
    let pd_index = ((leaf.base >> 21) & 511) as usize;
    // Present, read/write directory pointer, PPAT index 3 (uncached).
    // The real driver must independently verify/program the selected PAT.
    directories[root_index][pd_index] = leaf_dma | 0x1b;
    Ok(Intel32 { roots, leaf_dma, directories })
}

/// Upper directory images in root-to-leaf order, not programmed root
/// registers or channel instance blocks. The leaf bytes remain separate.
#[derive(Debug, PartialEq, Eq)]
pub struct Hierarchy {
    format: Format,
    root_dma: u64,
    leaf_dma: u64,
    directory_dma: [u64; 4],
    directories: Vec<[u64; ENTRIES]>,
}
impl Hierarchy {
    pub const fn format(&self) -> Format { self.format }
    pub const fn root_dma(&self) -> u64 { self.root_dma }
    pub const fn leaf_dma(&self) -> u64 { self.leaf_dma }
    pub fn directory_dma(&self) -> &[u64] { &self.directory_dma[..self.directories.len()] }
    pub fn directories(&self) -> &[[u64; ENTRIES]] { &self.directories }
    pub fn write_directory_le(&self, index: usize, out: &mut [u8]) -> Result<(), Error> {
        write_page(self.directories.get(index).ok_or(Error::Address)?, out)
    }
}

/// Explicit verified VM geometry. Translate-further mode is not encoded by
/// this builder; reject it instead of inferring block-fragment/TF bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmdGeometry { FourLevelNoTranslateFurther, Other }

/// GMC10 48-bit, 4 KiB, four-level conventional walk: PDB2, PDB1,
/// PDB0 then PTE. System-snooped directory pages without TF or huge pages.
/// Valid only for independently confirmed geometry. This is not the
/// special VMID0 GART layout, nor an SDMA VMID0 activation procedure.
pub fn amd_four_level(leaf: &Leaf, geometry: AmdGeometry, dirs: [u64; 3],
                      leaf_dma: u64) -> Result<Hierarchy, Error> {
    if leaf.format != Format::AmdGmc10System || geometry != AmdGeometry::FourLevelNoTranslateFurther {
        return Err(Error::Format);
    }
    let pages = [dirs[0], dirs[1], dirs[2], leaf_dma];
    validate_table_pages(leaf, &pages)?;
    let mut directories = blank_directories(3)?;
    for (level, shift) in [39, 30, 21].into_iter().enumerate() {
        let index = ((leaf.base >> shift) & 511) as usize;
        directories[level][index] = pages[level + 1] | 7;
    }
    Ok(Hierarchy { format: leaf.format, root_dma: dirs[0], leaf_dma,
        directory_dma: [dirs[0], dirs[1], dirs[2], 0], directories })
}

/// Turing MMU v2 4 KiB walk: PDE3 [48:47], PDE2 [46:38], PDE1 [37:29],
/// dual PDE0 [28:21], small PTE [20:12]. Our lower-half VA bound keeps
/// PDE3 index zero. PDE0 occupies 16 bytes; leave the big half invalid
/// and encode only the small half. No mixed or huge-page mapping, ATS
/// configuration, channel/PDB creation, or root publication is done.
pub fn turing_four_level(leaf: &Leaf, dirs: [u64; 4], leaf_dma: u64) -> Result<Hierarchy, Error> {
    if leaf.format != Format::NvidiaTuringV2 { return Err(Error::Format); }
    let pages = [dirs[0], dirs[1], dirs[2], dirs[3], leaf_dma];
    validate_table_pages(leaf, &pages)?;
    let mut directories = blank_directories(4)?;
    for (level, (shift, mask)) in [(47, 3), (38, 511), (29, 511)].into_iter().enumerate() {
        let index = ((leaf.base >> shift) & mask) as usize;
        // IS_PDE = 0, SYS_COH aperture = 2, VOL = 1, shifted address.
        directories[level][index] = (pages[level + 1] >> 4) | 0xc;
    }
    let index = ((leaf.base >> 21) & 255) as usize;
    directories[3][2 * index + 1] = (leaf_dma >> 4) | 0xc;
    Ok(Hierarchy { format: leaf.format, root_dma: dirs[0], leaf_dma,
        directory_dma: dirs, directories })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const A: u64 = 0x2_0000_0000;
    fn page(role: Role, va: u64, addr: u64, id: u64) -> Page {
        Page { role, gpu_va: va, dma_addr: addr, backing_id: id }
    }
    fn mappings(base: u64) -> [Page; 4] {
        [page(Role::Source, base + PAGE, A, 1),
         page(Role::Destination, base + 2 * PAGE, A + PAGE, 2),
         page(Role::Fence, base + 3 * PAGE, A + 2 * PAGE, 3),
         page(Role::Pushbuffer, base + 4 * PAGE, A + 3 * PAGE, 4)]
    }

    #[test]
    fn exact_words_and_sparse_zero_entries() {
        let p = mappings(0);
        let amd = build(Format::AmdGmc10System, 0, &p[..3]).unwrap();
        assert_eq!(&amd.words()[..5], &[0, 0x0003_0002_0000_0027, 0x0003_0002_0000_1047, 0x0003_0002_0000_2047, 0]);
        let intel = build(Format::IntelGen8Legacy32, 0, &p[..2]).unwrap();
        assert_eq!(&intel.words()[..5], &[0, A | 0x19, (A + PAGE) | 0x1b, 0, 0]);
        let nv = build(Format::NvidiaTuringV2, 0, &p).unwrap();
        assert_eq!(&nv.words()[..6], &[0, 0x0600_0000_2000_00cd, 0x0600_0000_2000_018d,
            0x0600_0000_2000_028d, 0x0600_0000_2000_03cd, 0]);
        assert!(nv.words()[5..].iter().all(|&w| w == 0));
        let mut out = vec![0xaa; PAGE as usize];
        assert_eq!(nv.write_le(&mut out[..4095]), Err(Error::ImageSize));
        assert!(out.iter().all(|&b| b == 0xaa));
        nv.write_le(&mut out).unwrap();
        assert_eq!(&out[8..16], &nv.words()[1].to_le_bytes());
    }

    #[test]
    fn rejects_wrong_roles_aliases_addresses_and_window() {
        let p = mappings(0);
        assert_eq!(build(Format::AmdGmc10System, 0, &p), Err(Error::Count));
        let mut q = p; q[3].role = Role::Fence;
        assert_eq!(build(Format::NvidiaTuringV2, 0, &q), Err(Error::Role));
        for bad in [
            Page { dma_addr: p[0].dma_addr, ..p[1] },
            Page { gpu_va: p[0].gpu_va, ..p[1] },
            Page { backing_id: p[0].backing_id, ..p[1] },
        ] {
            let mut q = p; q[1] = bad;
            assert_eq!(build(Format::NvidiaTuringV2, 0, &q), Err(Error::Aliased));
        }
        for bad in [
            Page { dma_addr: DMA_END, ..p[1] }, Page { dma_addr: A + 1, ..p[1] },
            Page { dma_addr: 0, ..p[1] }, Page { gpu_va: 0, ..p[1] },
            Page { gpu_va: WINDOW, ..p[1] }, Page { gpu_va: PAGE + 1, ..p[1] },
            Page { backing_id: 0, ..p[1] },
        ] {
            let mut q = p; q[1] = bad;
            assert_eq!(build(Format::NvidiaTuringV2, 0, &q), Err(Error::Address));
        }
        for base in [PAGE, INTEL_END, u64::MAX] {
            assert_eq!(build(Format::IntelGen8Legacy32, base, &p[..2]), Err(Error::Window));
        }
        assert_eq!(build(Format::AmdGmc10System, VA_END, &p[..3]), Err(Error::Window));
    }

    #[test]
    fn prepared_lease_reserves_omitted_direct_ring_and_status() {
        let p = mappings(0);
        let b = |p: Page, access| Binding { backing_id: p.backing_id, gpu_va: p.gpu_va, bytes: PAGE, access };
        let prepared = Prepared { source: b(p[0], Access::Read), destination: b(p[1], Access::Write),
            fence: b(p[2], Access::Write), commands: b(p[3], Access::Read),
            transport: TransportInfo::Direct { head: 0, tail: 0 }, initial_word: 0 };
        let dma = DmaPages { source: p[0].dma_addr, destination: p[1].dma_addr,
            fence: p[2].dma_addr, commands: p[3].dma_addr };
        let leaf = from_prepared(Format::IntelGen8Legacy32, 0, &prepared, dma).unwrap();
        let roots = [0x1000, 0x2000, 0x3000, 0x4000];
        assert_eq!(intel32(&leaf, roots, dma.commands), Err(Error::Aliased));
        assert_eq!(intel32(&leaf, roots, dma.fence), Err(Error::Aliased));
        assert_eq!(from_prepared(Format::IntelGen8Legacy32, 0, &prepared,
            DmaPages { commands: dma.source, ..dma }), Err(Error::Aliased));
        assert_eq!(from_prepared(Format::NvidiaTuringV2, 0, &prepared, dma), Err(Error::Format));
        let nv = Prepared { transport: TransportInfo::Turing { subchannel: 4 }, ..prepared };
        assert!(from_prepared(Format::NvidiaTuringV2, 0, &nv, dma).is_ok());
    }

    #[test]
    fn amd_hierarchy_exact_words_and_geometry_rejection() {
        let base = (255 << 39) | (511 << 30) | (511 << 21);
        let p = mappings(base);
        let leaf = build(Format::AmdGmc10System, base, &p[..3]).unwrap();
        let dirs = [0x1000, 0x2000, 0x3000];
        let geometry = AmdGeometry::FourLevelNoTranslateFurther;
        let tree = amd_four_level(&leaf, geometry, dirs, 0x4000).unwrap();
        assert_eq!(tree.root_dma(), 0x1000);
        assert_eq!(tree.directory_dma(), &dirs);
        assert_eq!(tree.directories()[0][255], 0x2007);
        assert_eq!(tree.directories()[1][511], 0x3007);
        assert_eq!(tree.directories()[2][511], 0x4007);
        assert_eq!(tree.directories().iter().flatten().filter(|&&w| w != 0).count(), 3);
        assert_eq!(amd_four_level(&leaf, AmdGeometry::Other, dirs, 0x4000), Err(Error::Format));
        assert_eq!(amd_four_level(&leaf, geometry, dirs, A), Err(Error::Aliased));
    }

    #[test]
    fn turing_dual_small_half_and_reserved_root_bits() {
        let base = (511 << 38) | (511 << 29) | (255 << 21);
        let p = mappings(base);
        let leaf = build(Format::NvidiaTuringV2, base, &p).unwrap();
        let dirs = [0x1000, 0x2000, 0x3000, 0x4000];
        let tree = turing_four_level(&leaf, dirs, 0x5000).unwrap();
        assert_eq!(tree.directories()[0][0], 0x20c);
        assert_eq!(tree.directories()[1][511], 0x30c);
        assert_eq!(tree.directories()[2][511], 0x40c);
        assert_eq!(tree.directories()[3][510], 0);
        assert_eq!(tree.directories()[3][511], 0x50c);
        assert_eq!(tree.directories().iter().flatten().filter(|&&w| w != 0).count(), 4);
        let mut out = vec![0; PAGE as usize];
        tree.write_directory_le(3, &mut out).unwrap();
        assert_eq!(&out[4080..4088], &[0; 8]);
        assert_eq!(&out[4088..], &0x50cu64.to_le_bytes());
        assert_eq!(turing_four_level(&leaf, dirs, dirs[0]), Err(Error::Aliased));
        assert_eq!(turing_four_level(&leaf, dirs, A), Err(Error::Aliased));
        let intel = build(Format::IntelGen8Legacy32, 0, &mappings(0)[..2]).unwrap();
        assert_eq!(turing_four_level(&intel, dirs, 0x5000), Err(Error::Format));
    }

    #[test]
    fn intel_four_roots_one_directory_entry_and_alias_rejection() {
        let base = (3 << 30) | (511 << 21);
        let p = mappings(base);
        let leaf = build(Format::IntelGen8Legacy32, base, &p[..2]).unwrap();
        let roots = [0x1000, 0x2000, 0x3000, 0x4000];
        let img = intel32(&leaf, roots, 0x5000).unwrap();
        assert_eq!(img.roots(), roots);
        assert_eq!(img.leaf_dma(), 0x5000);
        let present: Vec<_> = img.directories().iter().flatten().copied().enumerate()
            .filter(|&(_, entry)| entry != 0).collect();
        assert_eq!(present, [(2047, 0x501b)]);
        assert_eq!(intel32(&leaf, roots, A), Err(Error::Aliased));
        assert_eq!(intel32(&leaf, roots, roots[0]), Err(Error::Aliased));
        assert_eq!(intel32(&leaf, roots, DMA_END), Err(Error::Address));
        let nv = build(Format::NvidiaTuringV2, base, &p).unwrap();
        assert_eq!(intel32(&nv, roots, 0x5000), Err(Error::Format));
        let mut out = vec![0; 4096];
        img.write_directory_le(3, &mut out).unwrap();
        assert_eq!(&out[4088..], &0x501bu64.to_le_bytes());
    }
}
