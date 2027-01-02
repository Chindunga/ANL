//! Experimental, device-independent transfer queue metadata.
//!
//! The future privileged GPU service owns this queue. It must derive registrations
//! from exclusively pinned GPU-VM mappings, check backing ownership and zeroing,
//! and observe actual device fences. This type does **not** allocate or map GPU
//! memory, make an IOMMU domain, start a device, or accept client-supplied packets.
//! A lost queue cannot release registrations; the service must stop the engine,
//! block DMA and invalidate the GPU VM before discarding its metadata.
pub mod simulation;
use alloc::vec::Vec;
use super::packets;
use crate::agx::{resources, sync};

pub use super::packets::{Method, Packet, Profile};

pub const PAGE: u64 = 4096;
pub const MAX_COPY_BYTES: u64 = 4 << 20;
pub const MAX_MAPPED_BYTES: u64 = 256 << 20;
pub const MAX_BINDINGS: usize = 256;
// Conservative common lower virtual-address half, not the hardware maximum.
const VA_END: u64 = 1 << 47;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access { Read, Write, ReadWrite }
impl Access {
    const fn reads(self) -> bool { matches!(self, Self::Read | Self::ReadWrite) }
    const fn writes(self) -> bool { matches!(self, Self::Write | Self::ReadWrite) }
}

/// Metadata supplied by a trusted memory manager, never directly by an app.
/// A backing ID denotes one exclusive, non-aliased pinned object, not an address.
/// The caller must independently establish physical non-aliasing and GPU permissions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub backing_id: u64,
    pub gpu_va: u64,
    pub bytes: u64,
    pub access: Access,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handle { queue: u64, id: u64 }

/// Application-level work: only opaque handles and relative byte ranges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyRequest {
    pub source: Handle,
    pub source_offset: u64,
    pub destination: Handle,
    pub destination_offset: u64,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket { queue: u64, serial: u64 }
impl Ticket {
    pub const fn serial(self) -> u64 { self.serial }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Submission {
    ticket: Ticket,
    packet: Packet,
}
impl Submission {
    pub const fn ticket(&self) -> Ticket { self.ticket }
    /// Only the trusted driver consumes this. NVIDIA returns engine methods,
    /// not a channel pushbuffer; all profiles still need scheduler/fence commands.
    pub const fn packet(&self) -> &Packet { &self.packet }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Budget, Limit, Allocation, Range, InvalidHandle, Aliased, Access,
    Busy, Lost, InvalidCompletion, SerialExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State { Ready, InFlight(Ticket), Lost }

struct Entry { handle: Handle, binding: Binding }

/// One outstanding copy at a time. No mutable registrations while commands may
/// be executing. This is deliberately narrower than the future AGX graphics HAL.
pub struct Queue {
    id: u64,
    profile: Profile,
    budget: u64,
    used: u64,
    next_id: u64,
    entries: Vec<Entry>,
    timeline: sync::Timeline,
    state: State,
}

impl Queue {
    /// Profile is selected by a trusted, device-generation-specific backend.
    /// A PCI vendor match is not sufficient to select one.
    pub fn new(profile: Profile, budget: u64) -> Result<Self, Error> {
        if budget == 0 || budget > MAX_MAPPED_BYTES || budget % PAGE != 0 {
            return Err(Error::Budget);
        }
        let id = resources::next_pool();
        if id == 0 { return Err(Error::Limit); }
        Ok(Self { id, profile, budget, used: 0, next_id: 1, entries: Vec::new(),
            timeline: sync::Timeline::new(), state: State::Ready })
    }
    pub const fn state(&self) -> State { self.state }
    pub const fn mapped_bytes(&self) -> u64 { self.used }
    pub fn submitted(&self) -> u64 { self.timeline.submitted() }
    pub fn completed(&self) -> u64 { self.timeline.completed() }

    fn ready(&self) -> Result<(), Error> {
        match self.state {
            State::Ready => Ok(()), State::InFlight(_) => Err(Error::Busy), State::Lost => Err(Error::Lost),
        }
    }

    /// Record a mapping established by the trusted memory manager. No actual
    /// page-table update occurs here. Reject duplicate backing IDs and VA overlap.
    pub fn register(&mut self, binding: Binding) -> Result<Handle, Error> {
        self.ready()?;
        let end = binding.gpu_va.checked_add(binding.bytes).filter(|&e| e <= VA_END).ok_or(Error::Range)?;
        if binding.backing_id == 0 || binding.gpu_va == 0 || binding.gpu_va % PAGE != 0
            || binding.bytes == 0 || binding.bytes % PAGE != 0 {
            return Err(Error::Range);
        }
        if self.entries.iter().any(|e| {
            let b = e.binding;
            b.backing_id == binding.backing_id ||
                (binding.gpu_va < b.gpu_va + b.bytes && b.gpu_va < end)
        }) { return Err(Error::Aliased); }
        let used = self.used.checked_add(binding.bytes).filter(|&n| n <= self.budget).ok_or(Error::Budget)?;
        if self.entries.len() >= MAX_BINDINGS { return Err(Error::Limit); }
        let next = self.next_id.checked_add(1).ok_or(Error::Limit)?;
        self.entries.try_reserve(1).map_err(|_| Error::Allocation)?;
        let h = Handle { queue: self.id, id: self.next_id };
        self.entries.push(Entry { handle: h, binding });
        self.next_id = next;
        self.used = used;
        Ok(h)
    }

    fn index(&self, h: Handle) -> Result<usize, Error> {
        if h.queue != self.id { return Err(Error::InvalidHandle); }
        self.entries.iter().position(|e| e.handle == h).ok_or(Error::InvalidHandle)
    }

    /// Return metadata so the service can unmap a *completed* queue's buffer.
    /// The service is responsible for page-table invalidation and releasing pages.
    pub fn unregister(&mut self, h: Handle) -> Result<Binding, Error> {
        self.ready()?;
        let i = self.index(h)?;
        let b = self.entries.swap_remove(i).binding;
        self.used -= b.bytes;
        Ok(b)
    }

    fn resolve(&self, h: Handle, offset: u64, len: u64, read: bool) -> Result<u64, Error> {
        let b = self.entries[self.index(h)?].binding;
        if (read && !b.access.reads()) || (!read && !b.access.writes()) { return Err(Error::Access); }
        if offset % PAGE != 0 || offset.checked_add(len).is_none_or(|e| e > b.bytes) {
            return Err(Error::Range);
        }
        b.gpu_va.checked_add(offset).ok_or(Error::Range)
    }

    /// Validate the complete request, lower to generation-specific command
    /// words, then reserve a serial. An invalid request changes no queue state.
    /// Once returned, even a dispatch error must be treated as device loss until
    /// the actual hardware is proven quiescent. Never submit the packet twice.
    pub fn begin(&mut self, request: CopyRequest) -> Result<Submission, Error> {
        self.ready()?;
        let packet = self.validate(request)?;
        let serial = self.timeline.reserve().map_err(|_| Error::SerialExhausted)?;
        let ticket = Ticket { queue: self.id, serial };
        self.state = State::InFlight(ticket);
        Ok(Submission { ticket, packet })
    }

    fn validate(&self, request: CopyRequest) -> Result<Packet, Error> {
        if request.bytes == 0 || request.bytes > MAX_COPY_BYTES || request.bytes % PAGE != 0 {
            return Err(Error::Range);
        }
        if request.source == request.destination { return Err(Error::Aliased); }
        let src = self.resolve(request.source, request.source_offset, request.bytes, true)?;
        let dst = self.resolve(request.destination, request.destination_offset, request.bytes, false)?;
        Ok(packets::lower(self.profile, src, dst, request.bytes))
    }

    /// Trusted completion callback only, after observing the original hardware
    /// fence and making its writes visible. A ticket alone proves no completion.
    /// Reject foreign, stale, duplicate and unsolicited completions.
    pub fn observe_completion(&mut self, ticket: Ticket) -> Result<(), Error> {
        match self.state {
            State::Lost => return Err(Error::Lost),
            State::InFlight(current) if current == ticket => (),
            _ => return Err(Error::InvalidCompletion),
        }
        self.timeline.complete_through(ticket.serial).map_err(|_| Error::InvalidCompletion)?;
        self.state = State::Ready;
        Ok(())
    }

    /// On timeout, fault, uncertain dispatch or unexpected reset: refuse reuse,
    /// preserve all mapping metadata, and do not manufacture fence completion.
    pub fn mark_lost(&mut self) { self.state = State::Lost; }
}

/// Software scheduling for one isolated transfer engine. The driver still
/// owns the DMA mappings and must verify device retirement before complete().
/// Pending requests hold the registrations stable until drained or cancelled.
pub struct Scheduler {
    queue: Queue,
    pending: alloc::collections::VecDeque<CopyRequest>,
    deadline: Option<u64>,
}

impl Scheduler {
    pub const CAPACITY: usize = 64;
    pub fn new(profile: Profile, budget: u64) -> Result<Self, Error> {
        Ok(Self { queue: Queue::new(profile, budget)?, pending: Default::default(), deadline: None })
    }
    pub fn queue(&self) -> &Queue { &self.queue }
    pub fn pending(&self) -> usize { self.pending.len() }
    pub fn register(&mut self, b: Binding) -> Result<Handle, Error> {
        self.queue.ready()?;
        if !self.pending.is_empty() { return Err(Error::Busy); }
        self.queue.register(b)
    }
    pub fn unregister(&mut self, h: Handle) -> Result<Binding, Error> {
        self.queue.ready()?;
        if !self.pending.is_empty() { return Err(Error::Busy); }
        self.queue.unregister(h)
    }
    /// Validate the whole batch before adding any work. No serial is issued here.
    pub fn enqueue(&mut self, batch: &[CopyRequest]) -> Result<(), Error> {
        if self.queue.state() == State::Lost { return Err(Error::Lost); }
        if batch.is_empty() { return Err(Error::Range); }
        if batch.len() > Self::CAPACITY - self.pending.len() { return Err(Error::Limit); }
        for &r in batch { self.queue.validate(r)?; }
        self.pending.try_reserve(batch.len()).map_err(|_| Error::Allocation)?;
        self.pending.extend(batch.iter().copied());
        Ok(())
    }
    pub fn cancel_pending(&mut self) -> usize {
        let n = self.pending.len();
        self.pending.clear();
        n
    }
    /// Caller supplies monotonic milliseconds and a finite positive timeout.
    pub fn dispatch(&mut self, now: u64, timeout: u64) -> Result<Option<Submission>, Error> {
        self.check_deadline(now)?;
        self.queue.ready()?;
        let Some(&r) = self.pending.front() else { return Ok(None) };
        let deadline = now.checked_add(timeout).filter(|&d| d > now).ok_or(Error::Range)?;
        let work = self.queue.begin(r)?;
        self.pending.pop_front();
        self.deadline = Some(deadline);
        Ok(Some(work))
    }
    pub fn check_deadline(&mut self, now: u64) -> Result<(), Error> {
        if self.deadline.is_some_and(|d| now >= d) { self.fault(); }
        if self.queue.state() == State::Lost { Err(Error::Lost) } else { Ok(()) }
    }
    pub fn complete(&mut self, ticket: Ticket, now: u64) -> Result<(), Error> {
        self.check_deadline(now)?;
        self.queue.observe_completion(ticket)?;
        self.deadline = None;
        Ok(())
    }
    /// Submission uncertainty or timeout retains all mappings until external reset.
    pub fn fault(&mut self) {
        self.queue.mark_lost();
        self.deadline = None;
        self.cancel_pending();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(id: u64, va: u64, access: Access) -> Binding {
        Binding { backing_id: id, gpu_va: va, bytes: PAGE * 2, access }
    }
    fn two(profile: Profile) -> (Queue, CopyRequest) {
        let mut q = Queue::new(profile, PAGE * 4).unwrap();
        let source = q.register(binding(1, 0x1_0000_0000, Access::Read)).unwrap();
        let destination = q.register(binding(2, 0x2_0000_0000, Access::Write)).unwrap();
        (q, CopyRequest { source, source_offset: PAGE, destination, destination_offset: 0, bytes: PAGE })
    }

    #[test]
    fn schedule_checked_batches_and_quarantine_timeouts() {
        for profile in [Profile::AmdSdma52, Profile::IntelGen8Blt, Profile::NvidiaTuringCopy] {
            let mut s = Scheduler::new(profile, PAGE*4).unwrap();
            let source = s.register(binding(1, PAGE, Access::Read)).unwrap();
            let destination = s.register(binding(2, PAGE*3, Access::Write)).unwrap();
            let a = CopyRequest { source, destination, source_offset: 0, destination_offset: 0, bytes: PAGE };
            let b = CopyRequest { source_offset: PAGE, ..a };
            assert_eq!(s.enqueue(&[a, CopyRequest { bytes: 1, ..b }]), Err(Error::Range));
            assert_eq!(s.pending(), 0);
            assert_eq!(s.enqueue(&[a; Scheduler::CAPACITY+1]), Err(Error::Limit));
            s.enqueue(&[a,b]).unwrap();
            assert_eq!(s.unregister(source), Err(Error::Busy));
            assert_eq!(s.dispatch(u64::MAX, 1), Err(Error::Range));
            let first = s.dispatch(10, 5).unwrap().unwrap();
            assert_eq!(s.dispatch(11, 5), Err(Error::Busy));
            s.complete(first.ticket(), 12).unwrap();
            let second = s.dispatch(12, 5).unwrap().unwrap();
            assert_ne!(first.packet(), second.packet());
            assert_eq!(s.complete(first.ticket(), 13), Err(Error::InvalidCompletion));
            s.enqueue(&[a]).unwrap();
            assert_eq!(s.complete(second.ticket(), 17), Err(Error::Lost));
            assert_eq!(s.pending(), 0);
            assert_eq!(s.queue().completed(), 1);
            assert_eq!(s.unregister(source), Err(Error::Lost));
            assert_eq!(s.queue().mapped_bytes(), PAGE*4);
        }
    }

    #[test]
    fn checked_ranges_and_lifetime() {
        let (mut q, r) = two(Profile::AmdSdma52);
        assert_eq!(q.mapped_bytes(), PAGE * 4);
        assert_eq!(q.register(binding(3, 0x1_0000_1000, Access::Read)), Err(Error::Aliased));
        assert_eq!(q.register(binding(1, 0x3_0000_0000, Access::Read)), Err(Error::Aliased));
        assert_eq!(q.register(binding(3, 0x3_0000_0000, Access::Read)), Err(Error::Budget));
        let (_, foreign) = two(Profile::AmdSdma52);
        for (req, err) in [
            (CopyRequest { source: foreign.source, ..r }, Error::InvalidHandle),
            (CopyRequest { source: r.destination, destination: r.source, ..r }, Error::Access),
            (CopyRequest { destination: r.source, ..r }, Error::Aliased),
            (CopyRequest { source_offset: u64::MAX, ..r }, Error::Range),
            (CopyRequest { source_offset: PAGE * 2, ..r }, Error::Range),
            (CopyRequest { destination_offset: 4, ..r }, Error::Range),
            (CopyRequest { bytes: 0, ..r }, Error::Range),
            (CopyRequest { bytes: MAX_COPY_BYTES + PAGE, ..r }, Error::Range),
        ] {
            assert_eq!(q.begin(req), Err(err));
            assert_eq!((q.submitted(), q.completed(), q.state()), (0, 0, State::Ready));
        }
        let s = q.begin(r).unwrap();
        assert_eq!(s.ticket().serial(), 1);
        assert_eq!(q.completed(), 0);
        assert_eq!(q.begin(r), Err(Error::Busy));
        assert_eq!(q.unregister(r.source), Err(Error::Busy));
        assert_eq!(q.register(binding(3, 0x3000, Access::Read)), Err(Error::Busy));
        q.observe_completion(s.ticket()).unwrap();
        assert_eq!((q.submitted(), q.completed()), (1, 1));
        assert_eq!(q.observe_completion(s.ticket()), Err(Error::InvalidCompletion));
        let b = q.unregister(r.source).unwrap();
        let new = q.register(b).unwrap();
        assert_ne!(new, r.source);
        assert_eq!(q.begin(r), Err(Error::InvalidHandle));
    }

    #[test]
    fn loss_and_foreign_fence_do_not_release_memory() {
        let (mut a, copy) = two(Profile::IntelGen8Blt);
        let (mut b, other) = two(Profile::NvidiaTuringCopy);
        let s = a.begin(copy).unwrap();
        let t = b.begin(other).unwrap();
        assert_eq!(a.observe_completion(t.ticket()), Err(Error::InvalidCompletion));
        assert_eq!(a.completed(), 0);
        a.mark_lost();
        assert_eq!(a.observe_completion(s.ticket()), Err(Error::Lost));
        assert_eq!(a.unregister(copy.source), Err(Error::Lost));
        assert_eq!(a.begin(copy), Err(Error::Lost));
        assert_eq!((a.completed(), a.mapped_bytes()), (0, PAGE * 4));
        b.observe_completion(t.ticket()).unwrap();
        let next = b.begin(other).unwrap();
        assert_eq!(b.observe_completion(t.ticket()), Err(Error::InvalidCompletion));
        assert_eq!(b.completed(), 1);
        b.observe_completion(next.ticket()).unwrap();
    }

    #[test]
    fn mapping_bounds_and_limits() {
        assert!(matches!(Queue::new(Profile::AmdSdma52, 0), Err(Error::Budget)));
        assert!(matches!(Queue::new(Profile::AmdSdma52, MAX_MAPPED_BYTES + PAGE), Err(Error::Budget)));
        let mut q = Queue::new(Profile::AmdSdma52, MAX_MAPPED_BYTES).unwrap();
        for invalid in [
            binding(0, PAGE, Access::Read), binding(1, 0, Access::Read),
            binding(1, VA_END - PAGE, Access::Read), binding(1, u64::MAX, Access::Read),
            binding(1, PAGE + 4, Access::Read), Binding { bytes: 1, ..binding(1, PAGE, Access::Read) },
        ] { assert_eq!(q.register(invalid), Err(Error::Range)); }
        for i in 0..MAX_BINDINGS as u64 {
            q.register(binding(i + 1, (i + 1) * 2 * PAGE, Access::ReadWrite)).unwrap();
        }
        assert_eq!(q.register(binding(999, 0x1_0000_0000, Access::Read)), Err(Error::Limit));
        assert_eq!(q.mapped_bytes(), MAX_BINDINGS as u64 * PAGE * 2);
    }

    #[test]
    fn exact_vendor_packets_from_owned_ranges() {
        for profile in [Profile::AmdSdma52, Profile::IntelGen8Blt, Profile::NvidiaTuringCopy] {
            let (mut q, r) = two(profile);
            let s = q.begin(r).unwrap();
            match s.packet() {
                Packet::AmdSdma52(w) => assert_eq!(*w, [1, 4095, 0, 4096, 1, 0, 2]),
                Packet::IntelGen8Blt(w) => assert_eq!(*w,
                    [0x54f00008, 0x03cc1000, 0, 0x00010400, 0, 2, 0, 4096, 4096, 1]),
                Packet::NvidiaTuringCopy(m) => assert_eq!(*m, [
                    Method { offset: 0x400, value: 1 }, Method { offset: 0x404, value: 4096 },
                    Method { offset: 0x408, value: 2 }, Method { offset: 0x40c, value: 0 },
                    Method { offset: 0x410, value: 4096 }, Method { offset: 0x414, value: 4096 },
                    Method { offset: 0x418, value: 4096 }, Method { offset: 0x41c, value: 1 },
                    Method { offset: 0x300, value: 0x386 },
                ]),
            }
        }
    }

    #[test]
    fn maximum_packet_size_and_last_page() {
        for profile in [Profile::AmdSdma52, Profile::IntelGen8Blt, Profile::NvidiaTuringCopy] {
            let mut q = Queue::new(profile, 2 * MAX_COPY_BYTES).unwrap();
            let a = q.register(Binding { backing_id: 1, gpu_va: PAGE, bytes: MAX_COPY_BYTES, access: Access::Read }).unwrap();
            let b = q.register(Binding { backing_id: 2, gpu_va: VA_END - MAX_COPY_BYTES,
                bytes: MAX_COPY_BYTES, access: Access::Write }).unwrap();
            let s = q.begin(CopyRequest { source: a, source_offset: 0, destination: b,
                destination_offset: 0, bytes: MAX_COPY_BYTES }).unwrap();
            match s.packet() {
                Packet::AmdSdma52(w) => assert_eq!(w[1], 0x3f_ffff),
                Packet::IntelGen8Blt(w) => assert_eq!(w[3], 0x0400_0400),
                Packet::NvidiaTuringCopy(m) => assert_eq!(m[7].value, 1024),
            }
            q.observe_completion(s.ticket()).unwrap();
        }
    }
}
