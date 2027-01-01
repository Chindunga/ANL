//! Offline Turing C46F GPFIFO framing of an internally validated C5B5 copy.
//!
//! No class binding, context or channel creation, pushbuffer mapping, ring
//! publication, GP_PUT write or doorbell operation is performed here. The
//! trusted backend must establish and verify all of these separately. The
//! dedicated channel's CE subchannel must already be bound to C5B5. Never
//! accept an application-provided method list, GPFIFO entry or pushbuffer VA.
use super::copy::{Access, Binding, CopyRequest, Handle, Method, State, Ticket, PAGE};
use super::diagnostic::{self, CommandStream, DiagnosticProfile, DiagnosticQueue};

pub const PUSH_DWORDS: usize = 17;
pub const PUSH_BYTES: usize = PUSH_DWORDS * 4;
const GPFIFO_VA_END: u64 = 1 << 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Diagnostic(diagnostic::Error), CommandPage, Subchannel, Format }
impl From<diagnostic::Error> for Error {
    fn from(e: diagnostic::Error) -> Self { Self::Diagnostic(e) }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Submission {
    ticket: Ticket,
    pushbuffer: [u32; PUSH_DWORDS],
    entry: [u32; 2],
}
impl Submission {
    pub const fn ticket(&self) -> Ticket { self.ticket }
    pub const fn pushbuffer(&self) -> &[u32; PUSH_DWORDS] { &self.pushbuffer }
    pub const fn entry(&self) -> [u32; 2] { self.entry }
    pub fn pushbuffer_le(&self) -> [u8; PUSH_BYTES] {
        let mut bytes = [0; PUSH_BYTES];
        for (dst, word) in bytes.chunks_exact_mut(4).zip(self.pushbuffer) {
            dst.copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }
    pub fn entry_le(&self) -> [u8; 8] {
        let mut bytes = [0; 8];
        bytes[..4].copy_from_slice(&self.entry[0].to_le_bytes());
        bytes[4..].copy_from_slice(&self.entry[1].to_le_bytes());
        bytes
    }
}

/// A dedicated diagnostic queue with a private CPU-written, GPU-read-only
/// pushbuffer page. The future service owns the actual pinning, permissions,
/// CPU write visibility and FIFO slot retirement. Neither this page nor its
/// backing may be supplied to a client or mapped through a writable GPU alias.
pub struct TuringDiagnostic {
    queue: DiagnosticQueue,
    push_va: u64,
    subchannel: u8,
}

impl TuringDiagnostic {
    /// `subchannel` is a verified existing binding, not an app choice.
    /// `push` must be a private page in the channel's VM, below 2^40 as
    /// required by C46F GET/GET_HI. The GPFIFO table and control page are
    /// separate driver-owned allocations; this wrapper does not manage them.
    pub fn new(budget: u64, fence: Binding, push: Binding, subchannel: u8,
               initial_word: u32) -> Result<Self, Error> {
        if subchannel >= 8 { return Err(Error::Subchannel); }
        if push.access != Access::Read || push.bytes != PAGE ||
            push.gpu_va == 0 || push.gpu_va % PAGE != 0 ||
            push.gpu_va.checked_add(PAGE).is_none_or(|end| end > GPFIFO_VA_END) {
            return Err(Error::CommandPage);
        }
        let mut queue = DiagnosticQueue::new(DiagnosticProfile::NvidiaTuringCopy,
                                               budget, fence, initial_word)?;
        // The private handle never leaves this constructor. The diagnostic
        // queue enforces both backing identity and VA range non-overlap.
        queue.register(push)?;
        Ok(Self { queue, push_va: push.gpu_va, subchannel })
    }
    pub const fn state(&self) -> State { self.queue.state() }
    pub const fn mapped_bytes(&self) -> u64 { self.queue.mapped_bytes() }
    pub fn completed(&self) -> u64 { self.queue.completed() }
    pub fn register(&mut self, binding: Binding) -> Result<Handle, Error> {
        Ok(self.queue.register(binding)?)
    }
    pub fn unregister(&mut self, handle: Handle) -> Result<Binding, Error> {
        Ok(self.queue.unregister(handle)?)
    }
    pub fn mark_lost(&mut self) { self.queue.mark_lost(); }

    /// Call only after verifying the private FIFO has a free entry and the
    /// previous pushbuffer fetch has retired. Copy these bytes into protected
    /// memory, make them device-visible, then publish using the real driver.
    /// No retry or duplicate publication is allowed after reservation.
    pub fn begin(&mut self, request: CopyRequest, observed_before: u32) -> Result<Submission, Error> {
        let frame = self.queue.begin(request, observed_before)?;
        let CommandStream::Nvidia(methods) = frame.commands() else {
            self.mark_lost();
            return Err(Error::Format);
        };
        let Some(pushbuffer) = frame_methods(methods, self.subchannel) else {
            self.mark_lost();
            return Err(Error::Format);
        };
        // Unconditional, main-level, sync WAIT. GET stores bits [31:2]
        // in place; GET_HI is only eight bits. LENGTH counts dwords.
        let entry = [self.push_va as u32,
            ((self.push_va >> 32) as u32) | ((PUSH_DWORDS as u32) << 10) | (1 << 31)];
        Ok(Submission { ticket: frame.ticket(), pushbuffer, entry })
    }

    /// A real, ordered read of the private semaphore by the trusted driver.
    /// Completion is not a claim about FIFO slot reclamation; the backend
    /// must independently verify GP_GET and provide safe reuse.
    pub fn observe_writeback(&mut self, word: u32) -> Result<Option<Ticket>, Error> {
        Ok(self.queue.observe_writeback(word)?)
    }
}

// Four incrementing packets, never an arbitrary method encoder. The fixed
// expected offsets ensure accidental future CE layout drift fails closed.
fn frame_methods(methods: &[Method; 13], subchannel: u8) -> Option<[u32; PUSH_DWORDS]> {
    if subchannel >= 8 { return None; }
    let mut words = [0; PUSH_DWORDS];
    let mut at = 0;
    for (first, count, offset) in [(0, 8, 0x400u16), (8, 1, 0x300),
                                  (9, 3, 0x240), (12, 1, 0x300)] {
        words[at] = (1 << 29) | ((count as u32) << 16) |
            (u32::from(subchannel) << 13) | u32::from(offset / 4);
        at += 1;
        for i in 0..count {
            let method = methods[first + i];
            if method.offset != offset + (i as u16) * 4 { return None; }
            words[at] = method.value;
            at += 1;
        }
    }
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::copy;

    fn page(id: u64, va: u64, access: Access) -> Binding {
        Binding { backing_id: id, gpu_va: va, bytes: PAGE, access }
    }
    const PUSH_VA: u64 = 0xab_1234_5000;
    fn setup() -> (TuringDiagnostic, CopyRequest) {
        let mut q = TuringDiagnostic::new(4 * PAGE, page(1, 0x3_0000_0000, Access::Write),
            page(2, PUSH_VA, Access::Read), 4, 0).unwrap();
        let src = q.register(page(3, 0x1_0000_0000, Access::Read)).unwrap();
        let dst = q.register(page(4, 0x2_0000_0000, Access::Write)).unwrap();
        (q, CopyRequest { source: src, source_offset: 0, destination: dst,
                          destination_offset: 0, bytes: PAGE })
    }

    #[test]
    fn exact_turing_packet_and_little_endian_entry() {
        let (mut q, r) = setup();
        let s = q.begin(r, 0).unwrap();
        assert_eq!(s.pushbuffer(), &[0x2008_8100, 1, 0, 2, 0, 4096, 4096, 4096, 1,
            0x2001_80c0, 0x386, 0x2003_8090, 3, 0, 1, 0x2001_80c0, 0x0c]);
        assert_eq!(s.entry(), [0x1234_5000, 0x8000_44ab]);
        assert_eq!(&s.pushbuffer_le()[..4], &[0, 0x81, 8, 0x20]);
        assert_eq!(s.entry_le(), [0, 0x50, 0x34, 0x12, 0xab, 0x44, 0, 0x80]);
        assert_eq!(q.observe_writeback(0), Ok(None));
        assert_eq!(q.begin(r, 0), Err(Error::Diagnostic(diagnostic::Error::Queue(copy::Error::Busy))));
        assert_eq!(q.observe_writeback(1), Ok(Some(s.ticket())));
        let t = q.begin(r, 1).unwrap();
        assert_eq!(t.pushbuffer()[14], 2);
        assert_eq!(q.observe_writeback(2), Ok(Some(t.ticket())));
        assert_eq!(q.completed(), 2);
    }

    #[test]
    fn private_page_budget_and_loss() {
        let (mut q, r) = setup();
        assert_eq!(q.mapped_bytes(), 4 * PAGE);
        let alias = Error::Diagnostic(diagnostic::Error::Queue(copy::Error::Aliased));
        assert_eq!(q.register(page(5, PUSH_VA, Access::Read)), Err(alias));
        assert_eq!(q.register(page(2, 0x4000, Access::Read)), Err(alias));
        let _ = q.begin(r, 0).unwrap();
        assert_eq!(q.observe_writeback(9), Err(Error::Diagnostic(diagnostic::Error::UnexpectedWriteback)));
        assert_eq!(q.state(), State::Lost);
        assert_eq!(q.mapped_bytes(), 4 * PAGE);
        assert_eq!(q.unregister(r.source), Err(Error::Diagnostic(diagnostic::Error::Queue(copy::Error::Lost))));
    }

    #[test]
    fn rejects_unsafe_command_page_and_subchannel() {
        let fence = page(1, 0x1000, Access::Write);
        let good = page(2, GPFIFO_VA_END - PAGE, Access::Read);
        for bad in [page(2, GPFIFO_VA_END, Access::Read), page(2, 0, Access::Read),
                    page(2, 0x2004, Access::Read), page(2, 0x2000, Access::Write),
                    page(2, 0x2000, Access::ReadWrite), Binding { bytes: PAGE * 2, ..good }] {
            assert!(matches!(TuringDiagnostic::new(4 * PAGE, fence, bad, 4, 0), Err(Error::CommandPage)));
        }
        assert!(matches!(TuringDiagnostic::new(4 * PAGE, fence, good, 8, 0), Err(Error::Subchannel)));
        assert!(matches!(TuringDiagnostic::new(PAGE, fence, good, 4, 0),
            Err(Error::Diagnostic(diagnostic::Error::Queue(copy::Error::Budget)))));
        assert!(matches!(TuringDiagnostic::new(4 * PAGE, fence, page(2, 0x1000, Access::Read), 4, 0),
            Err(Error::Diagnostic(diagnostic::Error::Queue(copy::Error::Aliased)))));
        assert!(TuringDiagnostic::new(4 * PAGE, fence, good, 7, 0).is_ok());
    }

    #[test]
    fn only_exact_method_layout_and_valid_channels_are_encoded() {
        let (mut q, r) = setup();
        let frame = q.queue.begin(r, 0).unwrap();
        let CommandStream::Nvidia(methods) = frame.commands() else { panic!("C5B5 expected") };
        for ch in 0..8 {
            let words = frame_methods(methods, ch).unwrap();
            for i in [0, 9, 11, 15] {
                assert_eq!((words[i] >> 13) & 7, u32::from(ch));
            }
        }
        for i in 0..methods.len() {
            let mut invalid = *methods;
            invalid[i].offset ^= 4;
            assert!(frame_methods(&invalid, 4).is_none());
        }
        assert!(frame_methods(methods, 8).is_none());
    }
}
