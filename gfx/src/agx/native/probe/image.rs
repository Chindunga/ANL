//! Offline fixed-copy images. No mapping, publication or device access.
//! The broker and the VM builder consume the same immutable lease snapshot.
mod verify;
pub use verify::Mismatch;
use super::{stage, DiagnosticProfile, Prepared, Transport, PAGE_BYTES};
use super::super::gpu_vm::{self as vm, DmaPages, Format};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TablePage {
    pub dma: u64,
    /// Same pinned-allocation identity namespace as Prepared's four pages.
    pub backing_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { IncompatibleContext, InvalidTransport, Vm(vm::Error), Size }
impl From<vm::Error> for Error {
    fn from(e: vm::Error) -> Self { Self::Vm(e) }
}

enum Directories {
    Intel(vm::Intel32),
    Turing(vm::Hierarchy),
}

/// The descriptor stays paired with its original scratch images.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Descriptor {
    Intel { roots: [u64; 4], tail_bytes: usize },
    Turing { root: u64, gpfifo_le: [u8; 8] },
}

pub struct Image {
    prepared: Prepared,
    dma: DmaPages,
    tables: [TablePage; 5],
    leaf: vm::Leaf,
    directories: Directories,
    commands: Transport,
    descriptor: Descriptor,
}

/// Four Intel PDP directories or Turing PDE3..PDE0, then the leaf.
/// A single 2 MiB window is derived from the source GPU virtual address.
/// AMD's current VMID0 cache sequence cannot use the conventional GMC10
/// hierarchy. No CPU physical addresses are inferred from DMA addresses.
pub fn build(profile: DiagnosticProfile, p: Prepared, dma: DmaPages,
             tables: [TablePage; 5]) -> Result<Image, Error> {
    let format = match profile {
        DiagnosticProfile::IntelGen8Blt => Format::IntelGen8Legacy32,
        DiagnosticProfile::NvidiaTuringCopy => Format::NvidiaTuringV2,
        DiagnosticProfile::AmdSdma52 => return Err(Error::IncompatibleContext),
    };
    let bindings = [p.source, p.destination, p.fence, p.commands];
    for (i, table) in tables.iter().enumerate() {
        if table.backing_id == 0 { return Err(vm::Error::Address.into()); }
        if bindings.iter().any(|b| b.backing_id == table.backing_id) ||
            tables[..i].iter().any(|t| t.backing_id == table.backing_id) {
            return Err(vm::Error::Aliased.into());
        }
    }
    let base = p.source.gpu_va & !(vm::WINDOW - 1);
    let leaf = vm::from_prepared(format, base, &p, dma)?;
    let [a,b,c,d,last] = tables.map(|t| t.dma);
    let roots = [a,b,c,d];
    let (_, commands) = stage(profile, p).ok_or(Error::InvalidTransport)?;
    let (directories, descriptor) = match &commands {
        Transport::Direct(layout) => (
            Directories::Intel(vm::intel32(&leaf, roots, last)?),
            Descriptor::Intel { roots, tail_bytes: layout.new_tail() },
        ),
        Transport::Turing(submission) => (
            Directories::Turing(vm::turing_four_level(&leaf, roots, last)?),
            Descriptor::Turing { root: a, gpfifo_le: submission.entry_le() },
        ),
    };
    Ok(Image { prepared: p, dma, tables, leaf, directories, commands, descriptor })
}

impl Image {
    pub(super) fn replay_dma(&self) -> DmaPages { self.dma }
    pub(super) fn replay_fence_va(&self) -> u64 { self.prepared.fence.gpu_va }
    pub fn descriptor(&self) -> Descriptor { self.descriptor }
    pub fn tables(&self) -> &[TablePage; 5] { &self.tables }

    /// Write one complete scratch page. Invalid requests leave output intact.
    pub fn write_table(&self, index: usize, out: &mut [u8]) -> Result<(), Error> {
        if index >= self.tables.len() || out.len() != PAGE_BYTES { return Err(Error::Size); }
        if index == 4 { return Ok(self.leaf.write_le(out)?); }
        match &self.directories {
            Directories::Intel(h) => h.write_directory_le(index, out)?,
            Directories::Turing(h) => h.write_directory_le(index, out)?,
        }
        Ok(())
    }

    /// Always initialize the entire dedicated page, including unused space.
    pub fn write_commands(&self, out: &mut [u8]) -> Result<(), Error> {
        if out.len() != PAGE_BYTES { return Err(Error::Size); }
        out.fill(0);
        match &self.commands {
            Transport::Direct(layout) => layout.write_image(out).map_err(|_| Error::Size)?,
            Transport::Turing(s) => out[..super::turing::PUSH_BYTES].copy_from_slice(&s.pushbuffer_le()),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Access, Binding, TransportInfo};
    use DiagnosticProfile::*;

    fn fixture(profile: DiagnosticProfile) -> (Prepared, DmaPages, [TablePage; 5]) {
        let binding = |id: u64, access| Binding {
            backing_id: id, gpu_va: id * vm::PAGE, bytes: vm::PAGE, access,
        };
        let p = Prepared {
            source: binding(1, Access::Read), destination: binding(2, Access::Write),
            fence: binding(3, Access::Write), commands: binding(4, Access::Read),
            initial_word: 0, transport: if profile == NvidiaTuringCopy {
                TransportInfo::Turing { subchannel: 4 }
            } else { TransportInfo::Direct { head: 0, tail: 0 } },
        };
        let dma = DmaPages { source: 0x10000, destination: 0x11000, fence: 0x12000, commands: 0x13000 };
        let tables = [5,6,7,8,9].map(|id| TablePage { backing_id: id, dma: id * vm::PAGE });
        (p, dma, tables)
    }

    #[test]
    fn paired_transport_and_vm_bytes() {
        for profile in [IntelGen8Blt, NvidiaTuringCopy] {
            let (p, dma, tables) = fixture(profile);
            let image = build(profile, p, dma, tables).unwrap();
            let mut bytes = [0xff; PAGE_BYTES];
            image.write_commands(&mut bytes).unwrap();
            let used = match image.descriptor() {
                Descriptor::Intel { roots, tail_bytes } => {
                    assert_eq!(profile, IntelGen8Blt);
                    assert_eq!(roots, [0x5000, 0x6000, 0x7000, 0x8000]);
                    tail_bytes
                }
                Descriptor::Turing { root, gpfifo_le } => {
                    assert_eq!(profile, NvidiaTuringCopy);
                    assert_eq!(root, 0x5000);
                    assert_eq!(&gpfifo_le[..4], &0x4000u32.to_le_bytes());
                    super::super::turing::PUSH_BYTES
                }
            };
            assert!(bytes[..used].iter().any(|&b| b != 0));
            assert!(bytes[used..].iter().all(|&b| b == 0));
            let mut present = 0;
            for i in 0..5 {
                bytes.fill(0xff);
                image.write_table(i, &mut bytes).unwrap();
                present += bytes.chunks_exact(8).filter(|w| w.iter().any(|&b| b != 0)).count();
            }
            assert_eq!(present, if profile == IntelGen8Blt { 3 } else { 8 });
            bytes.fill(0xaa);
            assert_eq!(image.write_table(5, &mut bytes), Err(Error::Size));
            assert_eq!(image.write_commands(&mut bytes[..4095]), Err(Error::Size));
            assert_eq!(bytes, [0xaa; PAGE_BYTES]);
        }
    }

    #[test]
    fn distinct_dma_cannot_hide_shared_backing() {
        for profile in [IntelGen8Blt, NvidiaTuringCopy] {
            let (p, dma, mut tables) = fixture(profile);
            for id in 1..=8 {
                tables[4].backing_id = id;
                assert!(matches!(build(profile, p, dma, tables), Err(Error::Vm(vm::Error::Aliased))));
            }
            tables[4] = TablePage { backing_id: 9, dma: dma.commands };
            assert!(matches!(build(profile, p, dma, tables), Err(Error::Vm(vm::Error::Aliased))));
        }
    }

    #[test]
    fn incompatible_context_and_nonempty_ring_fail() {
        let (mut p, dma, tables) = fixture(IntelGen8Blt);
        assert!(matches!(build(AmdSdma52, p, dma, tables), Err(Error::IncompatibleContext)));
        p.transport = TransportInfo::Direct { head: 0, tail: 8 };
        assert!(matches!(build(IntelGen8Blt, p, dma, tables), Err(Error::InvalidTransport)));
        assert!(matches!(build(NvidiaTuringCopy, p, dma, tables), Err(Error::Vm(vm::Error::Format))));
    }

    #[test]
    fn verify_final_bytes_and_detect_corruption() {
        for profile in [IntelGen8Blt, NvidiaTuringCopy] {
            let (mut p, dma, tables) = fixture(profile);
            let base = if profile == IntelGen8Blt { 0xffe0_0000 } else { 0xff_ffe0_0000 };
            for b in [&mut p.source, &mut p.destination, &mut p.fence, &mut p.commands] {
                b.gpu_va += base;
            }
            if profile == IntelGen8Blt {
                p.transport = TransportInfo::Direct { head: 4088, tail: 4088 };
            }
            let image = build(profile, p, dma, tables).unwrap();
            let mut bytes = [[0u8; PAGE_BYTES]; 5];
            let mut commands = [0u8; PAGE_BYTES];
            image.write_commands(&mut commands).unwrap();
            for (i, page) in bytes.iter_mut().enumerate() { image.write_table(i, page).unwrap(); }
            let check = |c: &[u8], pages: &[[u8; PAGE_BYTES]; 5]| {
                image.verify(image.descriptor(), c, pages.each_ref().map(|b| b.as_slice()))
            };
            assert_eq!(check(&commands, &bytes), Ok(()));
            for i in 0..5 {
                bytes[i][4095] ^= 1;
                let why = if i == 4 { Mismatch::Leaf } else { Mismatch::Directory(i) };
                assert_eq!(check(&commands, &bytes), Err(why));
                bytes[i][4095] ^= 1;
            }
            bytes[4][8] ^= 2;
            assert_eq!(check(&commands, &bytes), Err(Mismatch::Leaf));
            bytes[4][8] ^= 2;
            for i in [0, 4095] {
                commands[i] ^= 1;
                assert_eq!(check(&commands, &bytes), Err(Mismatch::Commands));
                commands[i] ^= 1;
            }
            assert_eq!(check(&commands[..4095], &bytes), Err(Mismatch::Commands));
            let bad = Descriptor::Intel { roots: [0; 4], tail_bytes: 0 };
            assert_eq!(image.verify(bad, &commands, bytes.each_ref().map(|b| b.as_slice())),
                       Err(Mismatch::Descriptor));
        }
    }

    #[test]
    fn replay_preserves_outputs_on_bad_input() {
        use super::super::software::{Error as ReplayError, Snapshot};
        for profile in [IntelGen8Blt, NvidiaTuringCopy] {
            let (p, dma, tables) = fixture(profile);
            let image = build(profile, p, dma, tables).unwrap();
            let mut bytes = [[0u8; PAGE_BYTES]; 5];
            let mut commands = [0u8; PAGE_BYTES];
            image.write_commands(&mut commands).unwrap();
            for (i, page) in bytes.iter_mut().enumerate() { image.write_table(i, page).unwrap(); }
            let input = [0x51; PAGE_BYTES];
            let mut output = [0x7c; PAGE_BYTES];
            let mut status = 0;
            bytes[4][8] ^= 1;
            let snapshot = Snapshot { descriptor: image.descriptor(), commands: &commands,
                tables: bytes.each_ref().map(|b| b.as_slice()) };
            assert_eq!(image.replay(&snapshot, &input, &mut output, &mut status),
                       Err(ReplayError::Snapshot(Mismatch::Leaf)));
            assert_eq!(output, [0x7c; PAGE_BYTES]);
            assert_eq!(status, 0);
            bytes[4][8] ^= 1;
            let mut snapshot = Snapshot { descriptor: image.descriptor(), commands: &commands[..32],
                tables: bytes.each_ref().map(|b| b.as_slice()) };
            assert_eq!(image.replay(&snapshot, &input, &mut output, &mut status),
                       Err(ReplayError::Snapshot(Mismatch::Commands)));
            assert_eq!(output, [0x7c; PAGE_BYTES]);
            assert_eq!(status, 0);
            snapshot.commands = &commands;
            image.replay(&snapshot, &input, &mut output, &mut status).unwrap();
            assert_eq!(output, input);
            assert_eq!(status, 1);
        }
    }
}
