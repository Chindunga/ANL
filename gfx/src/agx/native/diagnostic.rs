//! Experimental AMD SDMA 5.2 / Intel Gen8 / NVIDIA Turing diagnostic command descriptions.
//!
//! **Offline only.** The intended first use is a privileged, exclusive-device,
//! fixed-copy diagnostic on a dedicated GPU VM. The engine, ring, VM, firmware,
//! CPU/device cache visibility and reset must first be established by a real
//! signed driver. The GCR sequence is the upstream global VMID-0 cache sync;
//! do not use it as a per-client VM flush or in a shared live graphics context.
//! The Intel path requires a kernel-owned GGTT status page, separate from the
//! copy's PPGTT; the NVIDIA path requires a dedicated C5B5 channel and non-peer virtual status
//! memory. No GPFIFO framing is supplied. This module never maps a status page,
//! reads MMIO, writes a ring or performs DMA.
use super::copy::{self, Access, Binding, CopyRequest, Handle, Method, Packet, Profile, State, Ticket, PAGE};

pub const AMD_FRAME_DWORDS: usize = 16;
pub const INTEL_FRAME_DWORDS: usize = 14;
pub const NVIDIA_FRAME_METHODS: usize = 13;
const FENCE_HEADER: u32 = 5 | (3 << 16); // SDMA FENCE, uncached memory type
const GCR_CONTROL: u32 = (1 << 15) | (1 << 14) | (1 << 9) | (1 << 8)
    | (1 << 7) | (1 << 5) | 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Queue(copy::Error), FencePage, UnexpectedWriteback, EpochExhausted }
impl From<copy::Error> for Error {
    fn from(e: copy::Error) -> Self { Self::Queue(e) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticProfile { AmdSdma52, IntelGen8Blt, NvidiaTuringCopy }
impl DiagnosticProfile {
    const fn lower(self) -> Profile {
        match self { Self::AmdSdma52 => Profile::AmdSdma52, Self::IntelGen8Blt => Profile::IntelGen8Blt, Self::NvidiaTuringCopy => Profile::NvidiaTuringCopy }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum CommandStream {
    /// Numeric dwords; ring framing and LE serialization are the driver's job.
    Amd([u32; AMD_FRAME_DWORDS]),
    /// Gen8 BCS blit and GGTT status write, not an execlist submission.
    Intel([u32; INTEL_FRAME_DWORDS]),
    /// CE class methods, not pushbuffer words or a GPFIFO entry.
    Nvidia([Method; NVIDIA_FRAME_METHODS]),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    ticket: Ticket,
    commands: CommandStream,
}
impl Frame {
    pub const fn ticket(&self) -> Ticket { self.ticket }
    pub const fn commands(&self) -> &CommandStream { &self.commands }
}

/// Limit a diagnostic to one in-flight transfer and a private, single-dword
/// writeback slot. Count the whole fence page against the registration budget.
pub struct DiagnosticQueue {
    queue: copy::Queue,
    fence_va: u64,
}

impl DiagnosticQueue {
    /// The privileged caller must have pinned and GPU-mapped this page, zeroed
    /// the writeback word and verified its visibility to the device and CPU.
    /// The page cannot be exposed as an app mapping, aliased or reused across
    /// device epochs without proven DMA quiescence and invalidation.
    /// For Intel, gpu_va is the privileged GGTT offset (not a PPGTT address);
    /// the same numeric range is conservatively reserved in copy metadata as
    /// well. The caller must ensure no other GGTT mapping can reach its backing.
    pub fn new(profile: DiagnosticProfile, budget: u64, fence: Binding, initial_word: u32) -> Result<Self, Error> {
        if fence.bytes != PAGE || fence.access != Access::Write { return Err(Error::FencePage); }
        if profile == DiagnosticProfile::IntelGen8Blt && fence.gpu_va >= (1u64 << 32) {
            return Err(Error::FencePage);
        }
        if initial_word != 0 { return Err(Error::UnexpectedWriteback); }
        let mut queue = copy::Queue::new(profile.lower(), budget)?;
        // A private handle is never returned: subsequent user-resource metadata
        // cannot overlap the fence's address or reuse its backing identity.
        queue.register(fence)?;
        Ok(Self { queue, fence_va: fence.gpu_va })
    }
    pub const fn state(&self) -> State { self.queue.state() }
    pub const fn mapped_bytes(&self) -> u64 { self.queue.mapped_bytes() }
    pub fn completed(&self) -> u64 { self.queue.completed() }
    pub fn register(&mut self, binding: Binding) -> Result<Handle, Error> { Ok(self.queue.register(binding)?) }
    pub fn unregister(&mut self, handle: Handle) -> Result<Binding, Error> { Ok(self.queue.unregister(handle)?) }
    pub fn mark_lost(&mut self) { self.queue.mark_lost(); }

    /// Before dispatch, the driver reads the trusted coherent status word.
    /// Bind the next copy to a never-reused 32-bit sequence for this epoch.
    /// Any dispatch uncertainty after begin must permanently mark this queue lost.
    pub fn begin(&mut self, request: CopyRequest, observed_before: u32) -> Result<Frame, Error> {
        match self.queue.state() {
            State::Lost => return Err(copy::Error::Lost.into()),
            State::InFlight(_) => return Err(copy::Error::Busy.into()),
            State::Ready => (),
        }
        let completed = self.queue.completed();
        if completed >= u32::MAX as u64 { return Err(Error::EpochExhausted); }
        if observed_before != completed as u32 {
            self.mark_lost();
            return Err(Error::UnexpectedWriteback);
        }
        let submission = self.queue.begin(request)?;
        let ticket = submission.ticket();
        let commands = match submission.packet() {
            Packet::AmdSdma52(copy) => {
                let mut words = [0; AMD_FRAME_DWORDS];
                words[..7].copy_from_slice(copy);
                // GCR request: global cache writeback/invalidation (VMID 0),
                // then one uncached 32-bit status write. No physical mode/IRQ.
                words[7..12].copy_from_slice(&[17, 0, GCR_CONTROL << 16, 0, 0]);
                words[12..16].copy_from_slice(&[FENCE_HEADER, self.fence_va as u32,
                    (self.fence_va >> 32) as u32, ticket.serial() as u32]);
                CommandStream::Amd(words)
            }
            Packet::NvidiaTuringCopy(copy) => {
                let mut methods = [Method { offset: 0, value: 0 }; NVIDIA_FRAME_METHODS];
                methods[..9].copy_from_slice(copy);
                // A separate C5B5 launch with no copy, one-word semaphore
                // release, system flush, Turing PLC mode zero, no reduction.
                methods[9..].copy_from_slice(&[
                    Method { offset: 0x240, value: (self.fence_va >> 32) as u32 },
                    Method { offset: 0x244, value: self.fence_va as u32 },
                    Method { offset: 0x248, value: ticket.serial() as u32 },
                    Method { offset: 0x300, value: (1 << 2) | (1 << 3) },
                ]);
                CommandStream::Nvidia(methods)
            }
            Packet::IntelGen8Blt(copy) => {
                let mut words = [0; INTEL_FRAME_DWORDS];
                words[..10].copy_from_slice(copy);
                // Gen8 MI_FLUSH_DW (four dwords), post-sync stored dword,
                // GGTT select. Fence offset is checked page-aligned and <4 GiB.
                let command = (0x26 << 23) | 2 | (1 << 14);
                words[10..].copy_from_slice(&[command, self.fence_va as u32 | 4, 0, ticket.serial() as u32]);
                CommandStream::Intel(words)
            }
        };
        Ok(Frame { ticket, commands })
    }

    /// Called only by the trusted driver after reading the private status page
    /// with the platform's required ordering/coherency. No app may supply
    /// this value. Previous completed value means pending; the exact current
    /// serial means completed. Any other value makes the diagnostic fail closed.
    /// Timeout/reset/IOMMU fault are external events and must call mark_lost.
    pub fn observe_writeback(&mut self, word: u32) -> Result<Option<Ticket>, Error> {
        let ticket = match self.queue.state() {
            State::Lost => return Err(copy::Error::Lost.into()),
            State::Ready => return Err(copy::Error::InvalidCompletion.into()),
            State::InFlight(t) => t,
        };
        if word == self.queue.completed() as u32 { return Ok(None); }
        if word != ticket.serial() as u32 {
            self.mark_lost();
            return Err(Error::UnexpectedWriteback);
        }
        self.queue.observe_completion(ticket)?;
        Ok(Some(ticket))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(backing_id: u64, gpu_va: u64, access: Access) -> Binding {
        Binding { backing_id, gpu_va, bytes: PAGE, access }
    }
    const FENCE: Binding = Binding { backing_id: 90, gpu_va: 0x3_0000_0000, bytes: PAGE, access: Access::Write };

    fn setup(profile: DiagnosticProfile) -> (DiagnosticQueue, CopyRequest) {
        let fence = if profile == DiagnosticProfile::IntelGen8Blt {
            Binding { gpu_va: 0x3000_0000, ..FENCE }
        } else { FENCE };
        let mut q = DiagnosticQueue::new(profile, 4 * PAGE, fence, 0).unwrap();
        let src = q.register(map(1, 0x1_0000_0000, Access::Read)).unwrap();
        let dst = q.register(map(2, 0x2_0000_0000, Access::Write)).unwrap();
        (q, CopyRequest { source: src, source_offset: 0, destination: dst, destination_offset: 0, bytes: PAGE })
    }

    #[test]
    fn exact_copy_cache_sync_and_fence_frame() {
        let (mut q, r) = setup(DiagnosticProfile::AmdSdma52);
        let a = q.begin(r, 0).unwrap();
        assert_eq!(a.commands(), &CommandStream::Amd([1, 4095, 0, 0, 1, 0, 2,
            17, 0, 0xc3a1_0000, 0, 0, 0x0003_0005, 0, 3, 1]));
        assert_eq!(q.observe_writeback(0), Ok(None));
        assert_eq!(q.completed(), 0);
        assert_eq!(q.begin(r, 0), Err(Error::Queue(copy::Error::Busy)));
        assert_eq!(q.observe_writeback(1), Ok(Some(a.ticket())));
        assert_eq!(q.completed(), 1);
        let b = q.begin(r, 1).unwrap();
        let CommandStream::Amd(words) = b.commands() else { panic!("AMD frame expected") };
        assert_eq!(words[15], 2);
        assert_eq!(q.observe_writeback(1), Ok(None));
        assert_eq!(q.observe_writeback(2), Ok(Some(b.ticket())));
        assert_eq!(q.observe_writeback(2), Err(Error::Queue(copy::Error::InvalidCompletion)));
    }

    #[test]
    fn gen8_ggtt_fence_is_distinct_from_ppgtt_copy() {
        assert!(matches!(DiagnosticQueue::new(DiagnosticProfile::IntelGen8Blt, PAGE, FENCE, 0), Err(Error::FencePage)));
        let (mut q, r) = setup(DiagnosticProfile::IntelGen8Blt);
        let f = q.begin(r, 0).unwrap();
        assert_eq!(f.commands(), &CommandStream::Intel([
            0x54f00008, 0x03cc1000, 0, 0x00010400, 0, 2, 0, 4096, 0, 1,
            0x13004002, 0x3000_0004, 0, 1,
        ]));
        assert_eq!(q.observe_writeback(0), Ok(None));
        assert_eq!(q.observe_writeback(1), Ok(Some(f.ticket())));
        assert_eq!(q.completed(), 1);
    }

    #[test]
    fn nvidia_semaphore_methods_and_previous_word() {
        let (mut q, r) = setup(DiagnosticProfile::NvidiaTuringCopy);
        let f = q.begin(r, 0).unwrap();
        let CommandStream::Nvidia(methods) = f.commands() else { panic!("NVIDIA frame expected") };
        assert_eq!(methods[8], Method { offset: 0x300, value: 0x386 });
        assert_eq!(&methods[9..], &[
            Method { offset: 0x240, value: 3 }, Method { offset: 0x244, value: 0 },
            Method { offset: 0x248, value: 1 }, Method { offset: 0x300, value: 0x0c },
        ]);
        assert_eq!(q.observe_writeback(0), Ok(None));
        assert_eq!(q.observe_writeback(1), Ok(Some(f.ticket())));
        let f2 = q.begin(r, 1).unwrap();
        let CommandStream::Nvidia(methods) = f2.commands() else { panic!("NVIDIA frame expected") };
        assert_eq!(methods[11].value, 2);
        assert_eq!(q.observe_writeback(0), Err(Error::UnexpectedWriteback));
        assert_eq!(q.state(), State::Lost);
        assert_eq!(q.completed(), 1);
    }

    #[test]
    fn fence_page_is_private_and_unexpected_value_loses_queue() {
        let (mut q, r) = setup(DiagnosticProfile::AmdSdma52);
        assert_eq!(q.register(map(91, FENCE.gpu_va, Access::Read)), Err(Error::Queue(copy::Error::Aliased)));
        assert_eq!(q.register(map(FENCE.backing_id, 0x4000, Access::Read)), Err(Error::Queue(copy::Error::Aliased)));
        let _ = q.begin(r, 0).unwrap();
        assert_eq!(q.observe_writeback(2), Err(Error::UnexpectedWriteback));
        assert_eq!(q.state(), State::Lost);
        assert_eq!(q.completed(), 0);
        assert_eq!(q.mapped_bytes(), 3 * PAGE);
        assert_eq!(q.observe_writeback(1), Err(Error::Queue(copy::Error::Lost)));
        assert_eq!(q.unregister(r.source), Err(Error::Queue(copy::Error::Lost)));
    }

    #[test]
    fn refuses_wrong_initial_word_or_nonexclusive_page_descriptor() {
        assert!(matches!(DiagnosticQueue::new(DiagnosticProfile::AmdSdma52, PAGE, FENCE, 9), Err(Error::UnexpectedWriteback)));
        assert!(matches!(DiagnosticQueue::new(DiagnosticProfile::AmdSdma52, PAGE * 2, Binding { bytes: PAGE * 2, ..FENCE }, 0), Err(Error::FencePage)));
        assert!(matches!(DiagnosticQueue::new(DiagnosticProfile::AmdSdma52, PAGE, Binding { access: Access::ReadWrite, ..FENCE }, 0), Err(Error::FencePage)));
        let (mut q, r) = setup(DiagnosticProfile::AmdSdma52);
        assert_eq!(q.begin(r, 1), Err(Error::UnexpectedWriteback));
        assert_eq!(q.state(), State::Lost);
    }
}
