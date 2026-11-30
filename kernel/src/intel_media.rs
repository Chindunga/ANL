//! Haswell VCS completion probe. No arbitrary command buffers are accepted.
//! The production backend is deliberately unavailable until VT-d can be
//! installed and the live graphics function taken over without disturbing GOP.
#[path = "intel_media/dmar.rs"]
mod dmar;
pub use dmar::{discover, Route, Topology, MAX_DMAR};

pub const PAGE: u64 = 4096;
pub const RING_IOVA: u64 = PAGE;
pub const STATUS_IOVA: u64 = 3 * PAGE;
const HWS_SEQNO: u32 = 0x100;
const MI_FLUSH_DW: u32 = (0x26 << 23) | 1;
const MI_STORE_DWORD_INDEX: u32 = (0x21 << 23) | 1;
const BREADCRUMB: u32 = MI_FLUSH_DW | (1 << 21) | (1 << 18) | (1 << 14);
const REPEATS: usize = 32;
pub const RING_WORDS: usize = 8 + 3 * REPEATS;

/// Kernel-owned ring program, not a decoder batch. This follows the Gen7
/// XCS repeated status write workaround; polling doesn't need MI_USER_INTERRUPT.
fn breadcrumb(seq: u32) -> [u32; RING_WORDS] {
    let mut words = [0; RING_WORDS];
    words[..3].copy_from_slice(&[BREADCRUMB, HWS_SEQNO | (1 << 2), seq]);
    for i in 0..REPEATS {
        let off = 3 + i * 3;
        words[off..off + 3].copy_from_slice(&[MI_STORE_DWORD_INDEX, HWS_SEQNO, seq]);
    }
    words[3 + 3 * REPEATS] = MI_FLUSH_DW;
    words
}

/// 39-bit legacy VT-d second-level image (three 4 KiB pages). This is not
/// a live domain: the backend must validate source ownership, SAGAW, the
/// DRHD's capabilities, publish the context and invalidate before use.
/// Physical page addresses: PDPT, PD, PT, ring, hardware status.
fn build_window(tables: &mut [[u64; 512]; 3], frames: [u64; 5], host_bits: u8) -> bool {
    for page in tables.iter_mut() { page.fill(0); }
    if !(32..=52).contains(&host_bits) { return false; }
    for (i, &p) in frames.iter().enumerate() {
        if p == 0 || p % PAGE != 0 || p >= 1u64 << host_bits || frames[..i].contains(&p) {
            return false;
        }
    }
    // Upper-level R/W permissions allow the status write; the ring leaf is RO.
    tables[0][0] = frames[1] | 3;
    tables[1][0] = frames[2] | 3;
    tables[2][(RING_IOVA / PAGE) as usize] = frames[3] | 1;
    tables[2][(STATUS_IOVA / PAGE) as usize] = frames[4] | 3;
    true
}

#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultCode {
    Complete = 0,
    NoRoute = 1,
    NoIsolation = 2,
    Fault = 3,
    Timeout = 4,
    Quarantined = 5,
}

/// # Safety
/// Prepare must establish exclusive engine ownership and pin five private,
/// zeroed, cache-managed pages; no DMA may be armed by prepare. A successful
/// install attests that this exact requester is isolated in a non-passthrough
/// VT-d context using only the supplied second-level image and that the GGTT
/// resolves ring/status only to that window. Check SAGAW, stale mappings,
/// firmware ownership, peer paths, cache visibility and invalidations.
/// Finish must handle partial install or submission and recheck hardware
/// fault status. It may return true only after quiescence (or reset), DMA
/// disabled, mappings revoked and invalidations completed in that order,
/// with no unreported device or translation fault. On false it must retain
/// ownership and the affected pages; they cannot be freed or reused.
pub unsafe trait IsolatedVcs {
    type Lease;
    fn prepare(&mut self, route: Route) -> Result<(Self::Lease, [u64; 5]), ResultCode>;
    fn install(&mut self, lease: &mut Self::Lease, tables: &[[u64; 512]; 3]) -> bool;
    fn submit(&mut self, lease: &mut Self::Lease, words: &[u32; RING_WORDS]) -> bool;
    /// Returns the synchronized status word and whether HEAD retired the entire probe.
    fn sample(&mut self, lease: &mut Self::Lease) -> Option<(u32, bool)>;
    fn finish(&mut self, lease: Self::Lease, reset: bool) -> bool;
}

pub struct Broker { last_seq: u32, quarantined: bool }

impl Broker {
    pub const fn new() -> Self { Self { last_seq: 0, quarantined: false } }

    pub fn run(&mut self, topology: Topology, backend: &mut impl IsolatedVcs,
               mut may_poll: impl FnMut() -> bool) -> ResultCode {
        use ResultCode::*;
        if self.quarantined { return Quarantined; }
        let Topology::Candidate(route) = topology else { return NoRoute; };
        // Never reuse a sentinel across requests, including failed requests.
        let Some(seq) = self.last_seq.checked_add(1) else { return Fault; };
        let (mut lease, frames) = match backend.prepare(route) {
            Ok(l) => l,
            Err(NoIsolation) => return NoIsolation,
            Err(Quarantined) => { self.quarantined = true; return Quarantined; }
            Err(_) => return Fault,
        };
        self.last_seq = seq;
        let mut tables = [[0; 512]; 3];
        let result = if build_window(&mut tables, frames, route.host_bits)
            && backend.install(&mut lease, &tables)
            && backend.submit(&mut lease, &breadcrumb(seq)) {
            let mut result = Timeout;
            // The caller's clock may stop; always enforce a finite poll budget.
            for _ in 0..100_000 {
                if !may_poll() { break; }
                match backend.sample(&mut lease) {
                    Some((observed, true)) if observed == seq => { result = Complete; break; }
                    Some(_) => core::hint::spin_loop(),
                    None => { result = Fault; break; }
                }
            }
            result
        } else { Fault };
        if backend.finish(lease, result != Complete) { result }
        else { self.quarantined = true; Quarantined }
    }
}

/// No path from a PCI match or a DMAR table to enabling DMA in this build.
pub struct DisabledVcs;
// SAFETY: prepare always fails without touching hardware; Lease is uninhabited.
unsafe impl IsolatedVcs for DisabledVcs {
    type Lease = core::convert::Infallible;
    fn prepare(&mut self, _: Route) -> Result<(Self::Lease, [u64; 5]), ResultCode> { Err(ResultCode::NoIsolation) }
    fn install(&mut self, l: &mut Self::Lease, _: &[[u64; 512]; 3]) -> bool { match *l {} }
    fn submit(&mut self, l: &mut Self::Lease, _: &[u32; RING_WORDS]) -> bool { match *l {} }
    fn sample(&mut self, l: &mut Self::Lease) -> Option<(u32, bool)> { match *l {} }
    fn finish(&mut self, l: Self::Lease, _: bool) -> bool { match l {} }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ResultCode::*;
    const ROUTE: Topology = Topology::Candidate(Route { drhd: 0xfed9_0000, host_bits: 39 });

    #[derive(Default)]
    struct Model {
        events: Vec<&'static str>, seq: u32, seen: u32, retired: bool,
        bad_frames: bool, install_fails: bool, submit_fails: bool, finish_fails: bool, sample_fails: bool,
    }
    // SAFETY: host-only state model; does not touch hardware or allocate DMA memory.
    unsafe impl IsolatedVcs for Model {
        type Lease = ();
        fn prepare(&mut self, _: Route) -> Result<((), [u64; 5]), ResultCode> {
            self.events.push("prepare");
            Ok(((), [0x10000, 0x20000, 0x30000, 0x40000, if self.bad_frames { 0x40000 } else { 0x50000 }]))
        }
        fn install(&mut self, _: &mut (), tables: &[[u64; 512]; 3]) -> bool {
            self.events.push("install");
            assert_eq!(&tables[2][..5], &[0, 0x40001, 0, 0x50003, 0]);
            !self.install_fails
        }
        fn submit(&mut self, _: &mut (), w: &[u32; RING_WORDS]) -> bool {
            self.events.push("submit"); self.seq = w[2]; !self.submit_fails
        }
        fn sample(&mut self, _: &mut ()) -> Option<(u32, bool)> {
            self.events.push("sample");
            (!self.sample_fails).then_some((self.seen, self.retired))
        }
        fn finish(&mut self, _: (), reset: bool) -> bool {
            self.events.push(if reset { "reset/revoke" } else { "retire/revoke" });
            !self.finish_fails
        }
    }

    #[test]
    fn fixed_packet_has_only_status_writes_and_is_tail_aligned() {
        let w = breadcrumb(42);
        assert_eq!(w.len() * 4 % 8, 0);
        assert_eq!(&w[..3], &[0x1324_4001, 0x104, 42]);
        for c in w[3..99].chunks_exact(3) { assert_eq!(c, &[0x1080_0001, 0x100, 42]); }
        assert_eq!(&w[99..], &[0x1300_0001, 0, 0, 0, 0]);
    }

    #[test]
    fn tables_map_only_two_distinct_pages_and_clear_on_rejection() {
        let mut t = [[u64::MAX; 512]; 3];
        assert!(build_window(&mut t, [0x10000, 0x20000, 0x30000, 0x40000, 0x50000], 39));
        let entries: Vec<_> = t.iter().flatten().copied().enumerate().filter(|&(_, e)| e != 0).collect();
        assert_eq!(entries, [(0, 0x20003), (512, 0x30003), (1025, 0x40001), (1027, 0x50003)]);
        assert!(!build_window(&mut t, [0x10000, 0x20000, 0x30000, 0x40000, 0x30000], 39));
        assert!(t.iter().flatten().all(|&e| e == 0));
        assert!(!build_window(&mut t, [0x10000, 0x20000, 0x30000, 0x40000, 1 << 39], 39));
        assert!(!build_window(&mut t, [0x10000, 0x20000, 0x30000, 0x40000, 0x50001], 39));
    }

    #[test]
    fn no_route_or_isolation_never_submits() {
        let mut b = Broker::new();
        let mut m = Model::default();
        assert_eq!(b.run(Topology::Absent, &mut m, || true), NoRoute);
        assert!(m.events.is_empty());
        assert_eq!(b.run(ROUTE, &mut DisabledVcs, || panic!()), NoIsolation);
    }

    #[test]
    fn completion_needs_retirement_and_fresh_breadcrumb() {
        let mut b = Broker::new();
        let mut m = Model { seen: 1, retired: true, ..Default::default() };
        assert_eq!(b.run(ROUTE, &mut m, || true), Complete);
        assert_eq!(m.events, ["prepare", "install", "submit", "sample", "retire/revoke"]);
        let mut polls = 0;
        assert_eq!(b.run(ROUTE, &mut m, || { polls += 1; polls == 1 }), Timeout);
        assert_eq!(m.seq, 2);
        assert_eq!(m.events.last(), Some(&"reset/revoke"));
        m.seen = 3;
        m.retired = false;
        assert_eq!(b.run(ROUTE, &mut m, || true), Timeout);
        assert_eq!(m.events.last(), Some(&"reset/revoke"));
    }

    #[test]
    fn no_submission_on_alias_or_partial_install() {
        let mut b = Broker::new();
        let mut m = Model { bad_frames: true, ..Default::default() };
        assert_eq!(b.run(ROUTE, &mut m, || panic!()), Fault);
        assert_eq!(m.events, ["prepare", "reset/revoke"]);
        let mut m = Model { install_fails: true, ..Default::default() };
        assert_eq!(b.run(ROUTE, &mut m, || panic!()), Fault);
        assert_eq!(m.events, ["prepare", "install", "reset/revoke"]);
    }

    #[test]
    fn partial_submit_or_fault_resets_and_failed_teardown_blocks_reuse() {
        let mut b = Broker::new();
        let mut m = Model { submit_fails: true, ..Default::default() };
        assert_eq!(b.run(ROUTE, &mut m, || panic!()), Fault);
        assert_eq!(m.events, ["prepare", "install", "submit", "reset/revoke"]);
        m.submit_fails = false;
        m.sample_fails = true;
        m.finish_fails = true;
        assert_eq!(b.run(ROUTE, &mut m, || true), Quarantined);
        let events = m.events.len();
        assert_eq!(b.run(ROUTE, &mut m, || panic!()), Quarantined);
        assert_eq!(m.events.len(), events);
    }
}
