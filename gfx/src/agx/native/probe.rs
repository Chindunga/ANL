//! Fixed one-page native copy bring-up broker. This is the only intended
//! first live copy diagnostic: no app buffers, addresses or arbitrary packets.
//! The shipped backend is Disabled, so no device is activated by this code.
//! Hardware-specific implementers must establish exclusive ownership, DMA
//! isolation and actual device lifecycle before an unsafe implementation.
pub mod image;
pub mod software;
mod wire;
use super::copy::{Access, Binding, CopyRequest, Ticket, PAGE};
use super::diagnostic::{DiagnosticProfile, DiagnosticQueue};
use super::{ring, turing};

pub const PAGE_BYTES: usize = PAGE as usize;
const BUDGET: u64 = 4 * PAGE;
pub const POLL_LIMIT: usize = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultCode { Complete, Unavailable, InvalidLease, Fault, Timeout, DataMismatch, Quarantined, Exhausted }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportInfo {
    /// Initial diagnostic uses only one private direct ring page, empty and
    /// retired. Offsets are normalized bytes, not raw hardware registers.
    Direct { head: usize, tail: usize },
    /// Dedicated C46F channel with this verified C5B5 subchannel binding.
    Turing { subchannel: u8 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prepared {
    pub source: Binding,
    pub destination: Binding,
    pub fence: Binding,
    pub commands: Binding,
    pub transport: TransportInfo,
    pub initial_word: u32,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Transport {
    Direct(ring::Layout),
    Turing(turing::Submission),
}
impl Transport {
    pub const fn ticket(&self) -> Ticket {
        match self { Self::Direct(p) => p.ticket(), Self::Turing(p) => p.ticket() }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    pub word: u32,
    /// Actual ring/FIFO fetch and execution retirement, independent of
    /// writeback. A semaphore alone is insufficient.
    pub retired: bool,
}

/// # Safety
/// Only privileged, device-matched backends may implement this trait.
/// prepare must exclusively own the correct engine and pin four distinct
/// private pages, identify their GPU mappings, initialize source bytes to
/// pattern and destination to their complement, initialize fence to zero,
/// and leave all device DMA disabled. Other required channel/control memory
/// is driver-owned and inaccessible to clients. No memory may be reclaimed
/// until quiescence and invalidation are confirmed. A failed prepare must
/// release safely or retain all affected resources and return Quarantined.
/// install must prove the exact requester, engine, isolation, no peer/alias
/// paths, actual page rights, coherency and verified initial state. It may
/// establish mappings, not dispatch commands. submit must publish exactly
/// the supplied transport once, with required ordering; false may mean
/// partial submission. sample must check device/translation faults and read
/// coherent private status and retirement, returning None on uncertainty.
/// Before publication, sample must independently confirm an idle transport
/// (retired = true) and a zero status word after installation.
/// readback must return actual synchronized source/destination bytes both
/// before and after submission, not synthesize success. finish must reset if requested, stop DMA, revoke the
/// mappings and confirm invalidations before releasing resources; false
/// must retain all affected resources and ownership permanently pending
/// independent recovery. A successful finish also checks for late faults.
pub unsafe trait IsolatedCopy {
    type Lease;
    fn prepare(&mut self, profile: DiagnosticProfile, pattern: &[u8; PAGE_BYTES])
        -> Result<(Self::Lease, Prepared), ResultCode>;
    fn install(&mut self, lease: &mut Self::Lease) -> bool;
    fn submit(&mut self, lease: &mut Self::Lease, transport: &Transport) -> bool;
    fn sample(&mut self, lease: &mut Self::Lease) -> Option<Observation>;
    fn readback(&mut self, lease: &mut Self::Lease, source: &mut [u8; PAGE_BYTES],
                destination: &mut [u8; PAGE_BYTES]) -> bool;
    fn finish(&mut self, lease: Self::Lease, reset: bool) -> bool;
}

enum Queue {
    Direct(DiagnosticQueue),
    Turing(turing::TuringDiagnostic),
}
impl Queue {
    fn observe(&mut self, word: u32) -> bool {
        match self {
            Self::Direct(q) => matches!(q.observe_writeback(word), Ok(Some(_))),
            Self::Turing(q) => matches!(q.observe_writeback(word), Ok(Some(_))),
        }
    }
    fn lost(&mut self) {
        match self { Self::Direct(q) => q.mark_lost(), Self::Turing(q) => q.mark_lost() }
    }
}

fn stage(profile: DiagnosticProfile, p: Prepared) -> Option<(Queue, Transport)> {
    let (queue, transport) = encode(profile, p)?;
    wire::check(profile, &p, &transport).then_some((queue, transport))
}

fn encode(profile: DiagnosticProfile, p: Prepared) -> Option<(Queue, Transport)> {
    if p.initial_word != 0 || p.source.bytes != PAGE || p.destination.bytes != PAGE ||
        p.fence.bytes != PAGE || p.commands.bytes != PAGE ||
        p.source.access != Access::Read || p.destination.access != Access::Write ||
        p.fence.access != Access::Write || p.commands.access != Access::Read {
        return None;
    }
    let request = |source, destination| CopyRequest {
        source, source_offset: 0, destination, destination_offset: 0, bytes: PAGE,
    };
    match (profile, p.transport) {
        (DiagnosticProfile::NvidiaTuringCopy, TransportInfo::Turing { subchannel }) => {
            let mut q = turing::TuringDiagnostic::new(BUDGET, p.fence, p.commands, subchannel, 0).ok()?;
            let src = q.register(p.source).ok()?;
            let dst = q.register(p.destination).ok()?;
            let desc = q.begin(request(src, dst), 0).ok()?;
            Some((Queue::Turing(q), Transport::Turing(desc)))
        }
        (DiagnosticProfile::AmdSdma52 | DiagnosticProfile::IntelGen8Blt,
            TransportInfo::Direct { head, tail }) => {
            let mut q = DiagnosticQueue::new(profile, BUDGET, p.fence, 0).ok()?;
            // Reserve command storage as a private read-only binding. The
            // backend must separately prove actual ring addressing rules.
            q.register(p.commands).ok()?;
            let src = q.register(p.source).ok()?;
            let dst = q.register(p.destination).ok()?;
            let frame = q.begin(request(src, dst), 0).ok()?;
            let desc = ring::plan(&frame, PAGE_BYTES, head, tail).ok()?;
            Some((Queue::Direct(q), Transport::Direct(desc)))
        }
        _ => None,
    }
}

/// Broker state belongs to an exclusive device instance. Never create a new
/// broker for a quarantined instance to evade the sticky lost state.
pub struct Broker { epoch: u32, quarantined: bool, retained_queue: Option<Queue> }
impl Broker {
    pub const fn new() -> Self { Self { epoch: 0, quarantined: false, retained_queue: None } }
    pub const fn quarantined(&self) -> bool { self.quarantined }
    pub fn run(&mut self, profile: DiagnosticProfile, backend: &mut impl IsolatedCopy,
               mut may_poll: impl FnMut() -> bool) -> ResultCode {
        use ResultCode::*;
        if self.quarantined { return Quarantined; }
        let Some(epoch) = self.epoch.checked_add(1) else { return Exhausted };
        self.epoch = epoch;
        // Vary the whole page by epoch and byte offset, not a single
        // constant pixel or status word. No cryptographic claim.
        let mut pattern = [0u8; PAGE_BYTES];
        let mut x = epoch;
        for ch in &mut pattern {
            x ^= x << 13; x ^= x >> 17; x ^= x << 5;
            *ch = x as u8;
        }
        let (mut lease, prepared) = match backend.prepare(profile, &pattern) {
            Ok(p) => p,
            Err(Quarantined) => { self.quarantined = true; return Quarantined; }
            Err(Unavailable) => return Unavailable,
            Err(_) => return Fault,
        };
        let mut staged = stage(profile, prepared);
        let result = if let Some((queue, transport)) = staged.as_mut() {
            let result = if !backend.install(&mut lease) { Fault }
            else {
                // Independently inspect the prepared state before publication:
                // a destination already containing the expected pattern must
                // never turn a no-op submission into a successful diagnostic.
                let mut source = pattern.map(|b| !b);
                let mut destination = pattern;
                if !backend.readback(&mut lease, &mut source, &mut destination) { Fault }
                else if source != pattern || destination.iter().zip(&pattern).any(|(&d, &p)| d != !p) { DataMismatch }
                // Preparation metadata can go stale during installation.
                // Never publish work to a busy engine or after cancellation.
                else if !may_poll() { Timeout }
                else if backend.sample(&mut lease) != Some(Observation { word: 0, retired: true }) { Fault }
                else if !may_poll() { Timeout }
                else if !backend.submit(&mut lease, transport) { Fault }
                else {
                    let mut result = Timeout;
                    let mut saw_current = false;
                    let current = transport.ticket().serial() as u32;
                    for _ in 0..POLL_LIMIT {
                        if !may_poll() { break; }
                        let Some(obs) = backend.sample(&mut lease) else { result = Fault; break };
                        if obs.word == current {
                            saw_current = true;
                            if obs.retired {
                                if !queue.observe(obs.word) { result = Fault; break; }
                                // Poison previous contents before reusing these
                                // arrays so a short/partial readback cannot pass.
                                for (s, &p) in source.iter_mut().zip(&pattern) { *s = !p; }
                                for (d, &p) in destination.iter_mut().zip(&pattern) { *d = !p; }
                                result = if !backend.readback(&mut lease, &mut source, &mut destination) { Fault }
                                    else if source != pattern || destination != pattern { DataMismatch }
                                    else { Complete };
                                break;
                            }
                        } else if obs.word != 0 || saw_current { result = Fault; break; }
                        core::hint::spin_loop();
                    }
                    result
                }
            };
            if result != Complete { queue.lost(); }
            result
        } else { InvalidLease };
        if backend.finish(lease, result != Complete) { result }
        else {
            self.quarantined = true;
            // Keep the logical mapping ledger as well as the backend's
            // mandatory ownership of actual pinned and device resources.
            self.retained_queue = staged.map(|(mut queue, _)| { queue.lost(); queue });
            Quarantined
        }
    }
}
impl Default for Broker { fn default() -> Self { Self::new() } }

pub struct Disabled;
// SAFETY: no lease is ever issued and no method touches hardware.
unsafe impl IsolatedCopy for Disabled {
    type Lease = core::convert::Infallible;
    fn prepare(&mut self, _: DiagnosticProfile, _: &[u8; PAGE_BYTES])
        -> Result<(Self::Lease, Prepared), ResultCode> { Err(ResultCode::Unavailable) }
    fn install(&mut self, l: &mut Self::Lease) -> bool { match *l {} }
    fn submit(&mut self, l: &mut Self::Lease, _: &Transport) -> bool { match *l {} }
    fn sample(&mut self, l: &mut Self::Lease) -> Option<Observation> { match *l {} }
    fn readback(&mut self, l: &mut Self::Lease, _: &mut [u8; PAGE_BYTES], _: &mut [u8; PAGE_BYTES]) -> bool { match *l {} }
    fn finish(&mut self, l: Self::Lease, _: bool) -> bool { match l {} }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    use ResultCode::*;

    struct Model {
        events: Vec<&'static str>, data: [u8; PAGE_BYTES], observations: Vec<Observation>,
        bad_binding: bool, install_fails: bool, submit_fails: bool, read_fails: bool,
        bad_data: bool, bad_source: bool, finish_fails: bool, pending_forever: bool,
        idle: Option<Observation>, submitted: bool, initial_bad: bool, initial_read_fails: bool, partial_initial: bool, partial_final: bool,
    }
    impl Model {
        fn new() -> Self {
            Self { events: Vec::new(), data: [0; PAGE_BYTES],
                observations: alloc::vec![Observation { word: 1, retired: true }],
                bad_binding: false, install_fails: false, submit_fails: false, read_fails: false,
                bad_data: false, bad_source: false, finish_fails: false, pending_forever: false,
                idle: Some(Observation { word: 0, retired: true }), submitted: false, initial_bad: false, initial_read_fails: false, partial_initial: false, partial_final: false }
        }
    }
    fn binding(id: u64, access: Access) -> Binding {
        Binding { backing_id: id, gpu_va: id * PAGE, bytes: PAGE, access }
    }
    // SAFETY: software-only test double, no DMA memory or device operations.
    unsafe impl IsolatedCopy for Model {
        type Lease = DiagnosticProfile;
        fn prepare(&mut self, profile: DiagnosticProfile, pattern: &[u8; PAGE_BYTES]) -> Result<(Self::Lease, Prepared), ResultCode> {
            self.events.push("prepare");
            self.data = *pattern;
            self.submitted = false;
            Ok((profile, Prepared {
                source: binding(1, Access::Read), destination: binding(2, Access::Write),
                fence: binding(3, Access::Write),
                commands: binding(if self.bad_binding { 1 } else { 4 }, Access::Read),
                transport: if profile == DiagnosticProfile::NvidiaTuringCopy {
                    TransportInfo::Turing { subchannel: 4 }
                } else { TransportInfo::Direct { head: 0, tail: 0 } },
                initial_word: 0,
            }))
        }
        fn install(&mut self, _: &mut Self::Lease) -> bool { self.events.push("install"); !self.install_fails }
        fn submit(&mut self, profile: &mut Self::Lease, t: &Transport) -> bool {
            self.events.push("submit");
            self.submitted = true;
            assert_eq!(t.ticket().serial(), 1);
            assert_eq!(matches!(t, Transport::Turing(_)), *profile == DiagnosticProfile::NvidiaTuringCopy);
            !self.submit_fails
        }
        fn sample(&mut self, _: &mut Self::Lease) -> Option<Observation> {
            if !self.submitted { self.events.push("idle"); return self.idle; }
            self.events.push("sample");
            if self.pending_forever { return Some(Observation { word: 0, retired: false }); }
            if self.observations.is_empty() { None } else { Some(self.observations.remove(0)) }
        }
        fn readback(&mut self, _: &mut Self::Lease, source: &mut [u8; PAGE_BYTES], dest: &mut [u8; PAGE_BYTES]) -> bool {
            self.events.push(if self.submitted { "readback" } else { "preflight" });
            if !self.submitted && self.partial_initial {
                source[..PAGE_BYTES-1].copy_from_slice(&self.data[..PAGE_BYTES-1]);
                for (d, &s) in dest[..PAGE_BYTES-1].iter_mut().zip(&self.data) { *d = !s; }
                return true;
            }
            if self.submitted && self.partial_final {
                source[..PAGE_BYTES-1].copy_from_slice(&self.data[..PAGE_BYTES-1]);
                dest[..PAGE_BYTES-1].copy_from_slice(&self.data[..PAGE_BYTES-1]);
                return true;
            }
            *source = self.data; *dest = self.data;
            if !self.submitted {
                if !self.initial_bad { for b in dest.iter_mut() { *b = !*b; } }
                return !self.initial_read_fails;
            }
            if self.bad_data { dest[PAGE_BYTES - 1] ^= 1; }
            if self.bad_source { source[0] ^= 1; }
            !self.read_fails
        }
        fn finish(&mut self, _: Self::Lease, reset: bool) -> bool {
            self.events.push(if reset { "reset/revoke" } else { "retire/revoke" });
            !self.finish_fails
        }
    }
    const AMD: DiagnosticProfile = DiagnosticProfile::AmdSdma52;

    #[test]
    fn all_transports_require_readback_and_retirement() {
        for profile in [AMD, DiagnosticProfile::IntelGen8Blt, DiagnosticProfile::NvidiaTuringCopy] {
            let mut m = Model::new();
            m.observations.insert(0, Observation { word: 1, retired: false });
            m.observations.insert(0, Observation { word: 0, retired: false });
            assert_eq!(Broker::new().run(profile, &mut m, || true), Complete);
            assert_eq!(m.events, ["prepare", "install", "preflight", "idle", "submit", "sample", "sample", "sample", "readback", "retire/revoke"]);
        }
    }

    #[test]
    fn invalid_lease_or_partial_setup_always_tears_down() {
        let mut m = Model::new();
        m.bad_binding = true;
        assert_eq!(Broker::new().run(AMD, &mut m, || true), InvalidLease);
        assert_eq!(m.events, ["prepare", "reset/revoke"]);
        let mut m = Model::new();
        m.install_fails = true;
        assert_eq!(Broker::new().run(AMD, &mut m, || true), Fault);
        assert_eq!(m.events, ["prepare", "install", "reset/revoke"]);
        let mut m = Model::new();
        m.submit_fails = true;
        assert_eq!(Broker::new().run(AMD, &mut m, || true), Fault);
        assert_eq!(m.events, ["prepare", "install", "preflight", "idle", "submit", "reset/revoke"]);
    }

    #[test]
    fn preflight_rejects_unchanged_destination_and_read_failure() {
        let mut m = Model::new();
        m.initial_bad = true;
        assert_eq!(Broker::new().run(AMD, &mut m, || true), DataMismatch);
        assert_eq!(m.events, ["prepare", "install", "preflight", "reset/revoke"]);
        let mut m = Model::new();
        m.initial_read_fails = true;
        assert_eq!(Broker::new().run(AMD, &mut m, || true), Fault);
        assert_eq!(m.events, ["prepare", "install", "preflight", "reset/revoke"]);
        let mut m = Model::new();
        m.partial_initial = true;
        assert_eq!(Broker::new().run(AMD, &mut m, || true), DataMismatch);
        assert_eq!(m.events, ["prepare", "install", "preflight", "reset/revoke"]);
        let mut m = Model::new();
        m.partial_final = true;
        assert_eq!(Broker::new().run(AMD, &mut m, || true), DataMismatch);
        assert_eq!(m.events.last(), Some(&"reset/revoke"));
    }

    #[test]
    fn reject_stale_install_or_expired_deadline_before_publication() {
        for profile in [AMD, DiagnosticProfile::IntelGen8Blt, DiagnosticProfile::NvidiaTuringCopy] {
            for idle in [None, Some(Observation { word: 1, retired: true }),
                         Some(Observation { word: 0, retired: false })] {
                let mut m = Model::new();
                m.idle = idle;
                assert_eq!(Broker::new().run(profile, &mut m, || true), Fault);
                assert_eq!(m.events, ["prepare", "install", "preflight", "idle", "reset/revoke"]);
                assert!(!m.submitted);
            }
            for budget in [0, 1] {
                let mut m = Model::new();
                let mut calls = 0;
                assert_eq!(Broker::new().run(profile, &mut m, || {
                    calls += 1;
                    calls <= budget
                }), Timeout);
                assert!(!m.submitted);
                assert_eq!(m.events.last(), Some(&"reset/revoke"));
            }
        }
    }

    #[test]
    fn stale_regressed_and_missing_status_never_read_back() {
        for observations in [alloc::vec![Observation { word: 9, retired: true }],
            alloc::vec![Observation { word: 1, retired: false }, Observation { word: 0, retired: false }],
            alloc::vec![]] {
            let mut m = Model::new();
            m.observations = observations;
            assert_eq!(Broker::new().run(AMD, &mut m, || true), Fault);
            assert!(!m.events.contains(&"readback"));
            assert_eq!(m.events.last(), Some(&"reset/revoke"));
        }
        let mut m = Model::new();
        assert_eq!(Broker::new().run(AMD, &mut m, || false), Timeout);
        assert!(!m.events.contains(&"sample"));
    }

    #[test]
    fn wrong_data_and_failed_teardown_never_report_success() {
        for (src, dst, read, expected) in [(true, false, false, DataMismatch),
            (false, true, false, DataMismatch), (false, false, true, Fault)] {
            let mut m = Model::new();
            m.bad_source = src; m.bad_data = dst; m.read_fails = read;
            assert_eq!(Broker::new().run(AMD, &mut m, || true), expected);
            assert_eq!(m.events.last(), Some(&"reset/revoke"));
        }
        let mut b = Broker::new();
        let mut m = Model::new();
        m.finish_fails = true;
        assert_eq!(b.run(AMD, &mut m, || true), Quarantined);
        let n = m.events.len();
        assert!(b.quarantined());
        assert!(b.retained_queue.is_some());
        assert_eq!(b.run(AMD, &mut m, || true), Quarantined);
        assert_eq!(m.events.len(), n);
    }

    #[test]
    fn bounded_polling_and_fresh_epoch_patterns() {
        let mut m = Model::new();
        m.pending_forever = true;
        assert_eq!(Broker::new().run(AMD, &mut m, || true), Timeout);
        assert_eq!(m.events.iter().filter(|&&e| e == "sample").count(), POLL_LIMIT);
        let mut b = Broker::new();
        let mut m = Model::new();
        assert_eq!(b.run(AMD, &mut m, || true), Complete);
        let before = m.data;
        m.observations.push(Observation { word: 1, retired: true });
        assert_eq!(b.run(AMD, &mut m, || true), Complete);
        assert_ne!(before, m.data);
    }

    #[test]
    fn disabled_and_exhausted_cannot_launch() {
        assert_eq!(Broker::new().run(AMD, &mut Disabled, || true), Unavailable);
        let mut b = Broker { epoch: u32::MAX, quarantined: false, retained_queue: None };
        let mut m = Model::new();
        assert_eq!(b.run(AMD, &mut m, || true), Exhausted);
        assert!(m.events.is_empty());
    }
}
