//! CPU replay for the first fixed diagnostic copy. All addresses are
//! synthetic keys into host slices. No hardware backend or capability.
use alloc::vec::Vec;
use super::{stage, Access, Binding, DiagnosticProfile, Prepared, Transport, TransportInfo, PAGE, PAGE_BYTES};
use super::image::{self, Descriptor, Image, TablePage};
use super::super::gpu_vm::DmaPages;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Allocation, Stage, Image(image::Error), Snapshot(image::Mismatch),
    Address, Packet, StaleFence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Replay {
    pub bytes: usize,
    pub fence: u32,
}

/// Borrowed, immutable copies of the six serialized diagnostic pages.
pub struct Snapshot<'a> {
    pub descriptor: Descriptor,
    pub commands: &'a [u8],
    pub tables: [&'a [u8]; 5],
}

fn dword(bytes: &[u8], index: usize) -> Result<u32, Error> {
    let b = bytes.get(index*4..index*4+4).ok_or(Error::Packet)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn pair(bytes: &[u8], lo: usize, hi: usize) -> Result<u64, Error> {
    Ok(u64::from(dword(bytes, lo)?) | (u64::from(dword(bytes, hi)?) << 32))
}

impl Snapshot<'_> {
    fn translate(&self, image: &Image, va: u64, write: bool) -> Result<u64, Error> {
        if va % PAGE != 0 { return Err(Error::Address); }
        let fetch = |dma: u64, slot: u64| {
            let i = image.tables().iter().position(|t| t.dma == dma).ok_or(Error::Address)?;
            let at = slot as usize * 2;
            pair(self.tables[i], at, at + 1)
        };
        let slot = (va >> 12) & 511;
        match self.descriptor {
            Descriptor::Intel { roots, .. } => {
                if va >= 1 << 32 { return Err(Error::Address); }
                let pd = fetch(roots[(va >> 30) as usize], (va >> 21) & 511)?;
                if pd & 3 != 3 { return Err(Error::Address); }
                let pte = fetch(pd & !4095, slot)?;
                if pte & 1 == 0 || (write && pte & 2 == 0) { return Err(Error::Address); }
                Ok(pte & !4095)
            }
            Descriptor::Turing { root, .. } => {
                if va >= 1 << 47 { return Err(Error::Address); }
                let mut ptr = root;
                for index in [va >> 47, (va >> 38) & 511, (va >> 29) & 511,
                              2 * ((va >> 21) & 255) + 1] {
                    let entry = fetch(ptr, index)?;
                    if entry & 0xff != 12 { return Err(Error::Address); }
                    ptr = (entry & !255) << 4;
                }
                let pte = fetch(ptr, slot)?;
                if pte & 1 == 0 || (write && pte & 64 != 0) { return Err(Error::Address); }
                Ok(((pte >> 8) & 0x000f_ffff_ffff) << 12)
            }
        }
    }
}

fn commit(source: &[u8; PAGE_BYTES], destination: &mut [u8; PAGE_BYTES],
          status: &mut u32, count: u64, fence: u32) -> Result<Replay, Error> {
    if *status != 0 { return Err(Error::StaleFence); }
    if count != PAGE || fence != 1 { return Err(Error::Packet); }
    destination.copy_from_slice(source);
    *status = fence;
    Ok(Replay { bytes: PAGE_BYTES, fence })
}

impl Image {
    /// Verify the entire snapshot before decoding any address. All errors
    /// preserve the destination and status. The status is a CPU model only.
    pub fn replay(&self, snapshot: &Snapshot<'_>, source: &[u8; PAGE_BYTES],
                  destination: &mut [u8; PAGE_BYTES], status: &mut u32) -> Result<Replay, Error> {
        let c = snapshot.commands;
        self.verify(snapshot.descriptor, c, snapshot.tables).map_err(Error::Snapshot)?;
        let dma = self.replay_dma();
        let (src, dst, count, fence) = match snapshot.descriptor {
            Descriptor::Intel { tail_bytes, .. } => {
                let at = (tail_bytes + PAGE_BYTES - 56) % PAGE_BYTES;
                let frame = c.get(at..at+56).ok_or(Error::Packet)?;
                // GGTT fence is outside PPGTT. Use the lease's status slot.
                if dword(frame, 11)? as u64 != (self.replay_fence_va() | 4) { return Err(Error::Address); }
                let extent = dword(frame, 3)?;
                let bytes = u64::from(extent >> 16) * u64::from(extent & 65535) * 4;
                (pair(frame, 8, 9)?, pair(frame, 4, 5)?, bytes, dword(frame, 13)?)
            }
            Descriptor::Turing { gpfifo_le, .. } => {
                let push = pair(&gpfifo_le, 0, 1)? & ((1u64 << 40) - 1);
                if snapshot.translate(self, push, false)? != dma.commands ||
                    snapshot.translate(self, pair(c, 13, 12)?, true)? != dma.fence {
                    return Err(Error::Address);
                }
                let bytes = u64::from(dword(c, 7)?) * u64::from(dword(c, 8)?);
                (pair(c, 2, 1)?, pair(c, 4, 3)?, bytes, dword(c, 14)?)
            }
        };
        if snapshot.translate(self, src, false)? != dma.source ||
            snapshot.translate(self, dst, true)? != dma.destination { return Err(Error::Address); }
        commit(source, destination, status, count, fence)
    }
}

/// Exercise the real staging path with synthetic private pages. AMD uses
/// a flat VMID0 address model only. No GMC hierarchy is paired with SDMA.
pub fn copy(profile: DiagnosticProfile, source: &[u8; PAGE_BYTES],
            destination: &mut [u8; PAGE_BYTES], status: &mut u32) -> Result<Replay, Error> {
    use DiagnosticProfile::*;
    if *status != 0 { return Err(Error::StaleFence); }
    let (base, transport) = match profile {
        IntelGen8Blt => (0xffe0_0000u64, TransportInfo::Direct { head: 4088, tail: 4088 }),
        NvidiaTuringCopy => (0xff_ffe0_0000, TransportInfo::Turing { subchannel: 7 }),
        AmdSdma52 => (0x1_0000_0000, TransportInfo::Direct { head: 4032, tail: 4032 }),
    };
    let binding = |id: u64, access| Binding {
        backing_id: id, gpu_va: base + id * PAGE, bytes: PAGE, access,
    };
    let p = Prepared {
        source: binding(1, Access::Read), destination: binding(2, Access::Write),
        fence: binding(3, Access::Write), commands: binding(4, Access::Read),
        transport, initial_word: 0,
    };
    if profile == AmdSdma52 {
        let (_, Transport::Direct(r)) = stage(profile, p).ok_or(Error::Stage)? else { return Err(Error::Stage) };
        let c = r.frame_bytes();
        if pair(c, 3, 4)? != p.source.gpu_va || pair(c, 5, 6)? != p.destination.gpu_va ||
            pair(c, 13, 14)? != p.fence.gpu_va { return Err(Error::Address); }
        return commit(source, destination, status, u64::from(dword(c, 1)?) + 1, dword(c, 15)?);
    }
    let dma = DmaPages { source: 0x1_0001_0000, destination: 0x1_0001_1000,
        fence: 0x1_0001_2000, commands: 0x1_0001_3000 };
    let tables = [5,6,7,8,9].map(|id| TablePage { backing_id: id, dma: 0x2_0000_0000 + id * PAGE });
    let image = image::build(profile, p, dma, tables).map_err(Error::Image)?;
    let mut buf = Vec::new();
    buf.try_reserve_exact(6 * PAGE_BYTES).map_err(|_| Error::Allocation)?;
    buf.resize(6 * PAGE_BYTES, 0u8);
    let (commands, pages) = buf.split_at_mut(PAGE_BYTES);
    image.write_commands(commands).map_err(Error::Image)?;
    for (i, page) in pages.chunks_exact_mut(PAGE_BYTES).enumerate() {
        image.write_table(i, page).map_err(Error::Image)?;
    }
    let pages: &[u8] = pages;
    let snapshot = Snapshot { descriptor: image.descriptor(), commands,
        tables: core::array::from_fn(|i| &pages[i*PAGE_BYTES..(i+1)*PAGE_BYTES]) };
    image.replay(&snapshot, source, destination, status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_all_profiles_and_reject_stale_status() {
        use DiagnosticProfile::*;
        for profile in [AmdSdma52, IntelGen8Blt, NvidiaTuringCopy] {
            let source = core::array::from_fn(|i| (i ^ (i >> 8)) as u8);
            let mut dest = source.map(|x| !x);
            let mut status = 0;
            assert_eq!(copy(profile, &source, &mut dest, &mut status), Ok(Replay { bytes: 4096, fence: 1 }));
            assert_eq!(source, dest);
            assert_eq!(status, 1);
            dest.fill(17);
            assert_eq!(copy(profile, &source, &mut dest, &mut status), Err(Error::StaleFence));
            assert_eq!(dest, [17; PAGE_BYTES]);
            assert_eq!(status, 1);
        }
    }
}
