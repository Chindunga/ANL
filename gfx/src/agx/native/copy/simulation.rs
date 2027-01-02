//! Deterministic CPU transport for transfer scheduling tests.
//! No MMIO, physical addresses, interrupt delivery or hardware capability.
use super::{Access, Binding, CopyRequest, Error, Handle, Packet, Profile, Scheduler, Submission,
            Ticket, MAX_COPY_BYTES, MAX_MAPPED_BYTES, PAGE};
use alloc::vec::Vec;
use core::ops::Range;

// Each client has its own address space. Exercise the high address words.
const SRC: u64 = 1 << 32;
const DST: u64 = 2 << 32;
pub const MAX_CLIENTS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Client { source: Handle, destination: Handle }

impl Client {
    pub fn region(self, source_offset: u64, destination_offset: u64, bytes: u64) -> CopyRequest {
        CopyRequest { source: self.source, destination: self.destination, source_offset, destination_offset, bytes }
    }
}

/// Cumulative simulated counters. Wait ends at dispatch, even for a
/// command that subsequently times out. Only successful copies earn bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Statistics {
    pub dispatched: u64,
    pub wait_ms: u64,
    pub max_wait_ms: u64,
    pub completed: u64,
    pub bytes: u64,
    pub cancelled: u64,
}

struct Context<'a> {
    arrivals: alloc::collections::VecDeque<u64>,
    stats: Statistics,
    weight: u8,
    remaining: u8,
    client: Client,
    queue: Scheduler,
    src: &'a [u8],
    dst: &'a mut [u8],
}

struct Flight { index: usize, due: u64, work: Submission }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Idle,
    Submitted(Client, Ticket),
    Waiting,
    Completed(Client, Ticket, u64),
}

/// One simulated engine, one command at a time. Weighted round robin
/// counts commands, independently of size. Time is supplied in milliseconds.
pub struct Engine<'a> {
    profile: Profile,
    clients: Vec<Context<'a>>,
    cursor: usize,
    active: Option<Flight>,
    now: u64,
    bytes_per_ms: Option<u64>,
    delay: u64,
    timeout: u64,
    lost: bool,
}

impl<'a> Engine<'a> {
    pub fn new(profile: Profile, delay: u64, timeout: u64) -> Result<Self, Error> {
        if delay == 0 || timeout == 0 { return Err(Error::Range); }
        Ok(Self { profile, bytes_per_ms: None, clients: Vec::new(), cursor: 0, active: None, now: 0, delay, timeout, lost: false })
    }

    /// Add transfer time, rounded up to whole milliseconds, to a fixed setup cost.
    pub fn with_bandwidth(profile: Profile, setup: u64, bytes_per_ms: u64, timeout: u64) -> Result<Self, Error> {
        if bytes_per_ms == 0 { return Err(Error::Range); }
        let mut engine = Self::new(profile, setup, timeout)?;
        engine.bytes_per_ms = Some(bytes_per_ms);
        Ok(engine)
    }

    /// Borrow disjoint buffers for the simulation lifetime. Nothing is pinned.
    pub fn attach(&mut self, src: &'a [u8], dst: &'a mut [u8]) -> Result<Client, Error> {
        self.attach_weighted(src, dst, 1)
    }

    /// One to eight commands per turn. A drained queue forfeits unused credit.
    pub fn attach_weighted(&mut self, src: &'a [u8], dst: &'a mut [u8], weight: u8) -> Result<Client, Error> {
        if !(1..=8).contains(&weight) { return Err(Error::Range); }
        if self.lost { return Err(Error::Lost); }
        if self.clients.len() == MAX_CLIENTS { return Err(Error::Limit); }
        let budget = (src.len() as u64).checked_add(dst.len() as u64)
            .filter(|&n| n <= MAX_MAPPED_BYTES).ok_or(Error::Budget)?;
        let mut queue = Scheduler::new(self.profile, budget)?;
        let source = queue.register(Binding { backing_id: 1, gpu_va: SRC, bytes: src.len() as u64, access: Access::Read })?;
        let destination = queue.register(Binding { backing_id: 2, gpu_va: DST, bytes: dst.len() as u64, access: Access::Write })?;
        let client = Client { source, destination };
        self.clients.try_reserve(1).map_err(|_| Error::Allocation)?;
        self.clients.push(Context { stats: Statistics::default(), arrivals: Default::default(), weight, remaining: weight, client, queue, src, dst });
        Ok(client)
    }

    /// Return the destination only after completion or cancellation of all work.
    /// Removal preserves the next turn and any other client's in-flight command.
    pub fn retire(&mut self, client: Client) -> Result<&'a mut [u8], Error> {
        if self.lost { return Err(Error::Lost); }
        let index = self.clients.iter().position(|c| c.client == client)
            .ok_or(Error::InvalidHandle)?;
        if self.clients[index].queue.pending() != 0 ||
            self.active.as_ref().is_some_and(|f| f.index == index) {
            return Err(Error::Busy);
        }
        let retired = self.clients.remove(index);
        if let Some(f) = &mut self.active {
            if f.index > index { f.index -= 1; }
        }
        if self.cursor > index { self.cursor -= 1; }
        if self.cursor == self.clients.len() { self.cursor = 0; }
        Ok(retired.dst)
    }

    fn context(&mut self, client: Client) -> Result<&mut Context<'a>, Error> {
        if self.lost { return Err(Error::Lost); }
        self.clients.iter_mut().find(|c| c.client == client).ok_or(Error::InvalidHandle)
    }

    /// Remains readable after a fault for diagnosis.
    pub fn statistics(&self, client: Client) -> Result<Statistics, Error> {
        self.clients.iter().find(|c| c.client == client).map(|c| c.stats).ok_or(Error::InvalidHandle)
    }

    /// Arrival time is the most recent poll, or zero before the first poll.
    pub fn enqueue(&mut self, client: Client, requests: &[CopyRequest]) -> Result<(), Error> {
        let now = self.now;
        let c = self.context(client)?;
        if requests.len() > Scheduler::CAPACITY - c.queue.pending() { return Err(Error::Limit); }
        c.arrivals.try_reserve(requests.len()).map_err(|_| Error::Allocation)?;
        c.queue.enqueue(requests)?;
        c.arrivals.extend(requests.iter().map(|_| now));
        Ok(())
    }

    /// Never retract a published command.
    pub fn cancel(&mut self, client: Client) -> Result<usize, Error> {
        let c = self.context(client)?;
        let count = c.queue.cancel_pending();
        c.arrivals.clear();
        c.stats.cancelled = c.stats.cancelled.saturating_add(count as u64);
        if c.remaining < c.weight {
            c.remaining = c.weight;
            self.cursor = (self.cursor + 1) % self.clients.len();
        }
        Ok(count)
    }

    pub fn output(&self, client: Client) -> Result<&[u8], Error> {
        let c = self.clients.iter().find(|c| c.client == client).ok_or(Error::InvalidHandle)?;
        Ok(&*c.dst)
    }

    /// An uncertain completion stops the entire shared engine, including
    /// clients that have not dispatched yet. No fabricated completions.
    pub fn fault(&mut self) {
        self.lost = true;
        self.active = None;
        for c in &mut self.clients { c.arrivals.clear(); c.queue.fault(); }
    }

    /// One observable transition. An unobserved completion at or beyond
    /// the deadline is a timeout, even when the modelled delay is shorter.
    pub fn poll(&mut self, now: u64) -> Result<Event, Error> {
        if self.lost { return Err(Error::Lost); }
        if now < self.now { return Err(Error::Range); }
        self.now = now;
        if let Some(f) = &self.active {
            if self.clients[f.index].queue.check_deadline(now).is_err() {
                self.fault();
                return Err(Error::Lost);
            }
            if now < f.due { return Ok(Event::Waiting); }
            let c = &mut self.clients[f.index];
            let Some((src, dst)) = ranges(f.work.packet(), c.src.len(), c.dst.len()) else {
                self.fault();
                return Err(Error::Range);
            };
            let ticket = f.work.ticket();
            let bytes = src.len() as u64;
            c.dst[dst].copy_from_slice(&c.src[src]);
            if c.queue.complete(ticket, now).is_err() {
                self.fault();
                return Err(Error::InvalidCompletion);
            }
            c.stats.completed = c.stats.completed.saturating_add(1);
            c.stats.bytes = c.stats.bytes.saturating_add(bytes);
            self.active = None;
            return Ok(Event::Completed(c.client, ticket, bytes));
        }
        let n = self.clients.len();
        for offset in 0..n {
            let index = (self.cursor + offset) % n;
            let c = &mut self.clients[index];
            let Some(request) = c.queue.pending.front() else { continue };
            let transfer = self.bytes_per_ms.map_or(0, |rate| request.bytes.div_ceil(rate));
            let due = now.checked_add(self.delay).and_then(|t| t.checked_add(transfer)).ok_or(Error::Range)?;
            let arrival = *c.arrivals.front().ok_or(Error::InvalidCompletion)?;
            if let Some(work) = c.queue.dispatch(now, self.timeout)? {
                c.arrivals.pop_front();
                let wait = now - arrival;
                c.stats.dispatched = c.stats.dispatched.saturating_add(1);
                c.stats.wait_ms = c.stats.wait_ms.saturating_add(wait);
                c.stats.max_wait_ms = c.stats.max_wait_ms.max(wait);
                let ticket = work.ticket();
                self.active = Some(Flight { index, due, work });
                c.remaining -= 1;
                if c.remaining == 0 || c.queue.pending() == 0 {
                    c.remaining = c.weight;
                    self.cursor = (index + 1) % n;
                } else {
                    self.cursor = index;
                }
                return Ok(Event::Submitted(c.client, ticket));
            }
        }
        Ok(Event::Idle)
    }
}

// Decode the generated packet itself. Never use a pointer derived from a GPU VA.
fn ranges(packet: &Packet, src_len: usize, dst_len: usize) -> Option<(Range<usize>, Range<usize>)> {
    let address = |lo: u32, hi: u32| u64::from(lo) | (u64::from(hi) << 32);
    let (src, dst, bytes) = match packet {
        Packet::AmdSdma52(p) => {
            if p[0] != 1 || p[2] != 0 { return None; }
            (address(p[3],p[4]), address(p[5],p[6]), u64::from(p[1])+1)
        }
        Packet::IntelGen8Blt(p) => {
            if p[0] != 0x54f0_0008 || p[1] != 0x03cc_1000 || p[2] != 0 ||
                p[3] & 65535 != 1024 || p[6] != 0 || p[7] != 4096 { return None; }
            (address(p[8],p[9]), address(p[4],p[5]), u64::from(p[3] >> 16)*PAGE)
        }
        Packet::NvidiaTuringCopy(m) => {
            if m.iter().take(8).enumerate().any(|(i, v)| v.offset != 0x400 + i as u16*4) ||
                m[4..7].iter().any(|v| v.value != 4096) || m[8].offset != 0x300 || m[8].value != 0x386 {
                return None;
            }
            (address(m[1].value,m[0].value), address(m[3].value,m[2].value), u64::from(m[7].value)*PAGE)
        }
    };
    if bytes == 0 || bytes > MAX_COPY_BYTES || bytes % PAGE != 0 { return None; }
    let checked = |va: u64, base: u64, len: usize| {
        let start = va.checked_sub(base)?;
        let end = start.checked_add(bytes)?;
        (start % PAGE == 0 && end <= len as u64).then_some(start as usize..end as usize)
    };
    Some((checked(src, SRC, src_len)?, checked(dst, DST, dst_len)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    const P: usize = PAGE as usize;
    const PROFILES: [Profile; 3] = [Profile::AmdSdma52, Profile::IntelGen8Blt, Profile::NvidiaTuringCopy];

    #[test]
    fn rotate_clients_keep_fifo_and_cancel_only_pending_work() {
        for profile in PROFILES {
            let mut a = vec![0x55; P*4];
            let b = vec![0xaa; P*4];
            a[P..2*P].fill(9);
            let mut out_a = vec![0; P*4];
            let mut out_b = vec![0; P*4];
            let mut e = Engine::new(profile, 2, 10).unwrap();
            let x = e.attach(&a, &mut out_a).unwrap();
            let y = e.attach(&b, &mut out_b).unwrap();
            let first = x.region(PAGE, PAGE, 2*PAGE);
            assert_eq!(e.enqueue(x, &[first, y.region(0,0,PAGE)]), Err(Error::InvalidHandle));
            assert_eq!(e.poll(0), Ok(Event::Idle));
            e.enqueue(x, &[first, x.region(0,0,PAGE)]).unwrap();
            e.enqueue(y, &[y.region(0,0,PAGE); 3]).unwrap();
            let Event::Submitted(cx, tx) = e.poll(1).unwrap() else { panic!() };
            assert_eq!(cx, x);
            assert_eq!(e.poll(0), Err(Error::Range));
            assert_eq!(e.poll(2), Ok(Event::Waiting));
            assert!(e.output(x).unwrap().iter().all(|&v| v == 0));
            assert_eq!(e.poll(3), Ok(Event::Completed(x, tx, 2*PAGE)));
            assert_eq!(&e.output(x).unwrap()[P..3*P], &a[P..3*P]);
            let Event::Submitted(cy, ty) = e.poll(3).unwrap() else { panic!() };
            assert_eq!(cy, y);
            assert_ne!(ty, tx);
            assert_eq!(e.cancel(y), Ok(2));
            assert_eq!(e.poll(5), Ok(Event::Completed(y, ty, PAGE)));
            let Event::Submitted(cx, next) = e.poll(5).unwrap() else { panic!() };
            assert_eq!((cx, next.serial()), (x, 2));
            assert_eq!(e.poll(7), Ok(Event::Completed(x, next, PAGE)));
            assert_eq!(e.poll(7), Ok(Event::Idle));
            assert_eq!(&e.output(x).unwrap()[..3*P], &a[..3*P]);
            assert_eq!(&e.output(y).unwrap()[..P], &b[..P]);
            assert!(e.output(x).unwrap()[3*P..].iter().all(|&v| v == 0));
            assert!(e.output(y).unwrap()[P..].iter().all(|&v| v == 0));
        }
    }

    #[test]
    fn weighted_turns_and_independent_retirement() {
        for profile in PROFILES {
            let src = vec![7; P];
            let mut a = vec![0; P];
            let mut b = vec![0; P];
            let mut e = Engine::new(profile, 1, 5).unwrap();
            let x = e.attach_weighted(&src, &mut a, 2).unwrap();
            let y = e.attach(&src, &mut b).unwrap();
            e.enqueue(x, &[x.region(0,0,PAGE); 4]).unwrap();
            e.enqueue(y, &[y.region(0,0,PAGE); 2]).unwrap();
            assert_eq!(e.retire(y), Err(Error::Busy));
            for (i, client) in [x,x,y,x,x,y].into_iter().enumerate() {
                let now = i as u64;
                let Event::Submitted(id, ticket) = e.poll(now).unwrap() else { panic!() };
                assert_eq!(id, client);
                assert_eq!(e.retire(client), Err(Error::Busy));
                if i == 5 {
                    let dst = e.retire(x).unwrap();
                    assert_eq!(&*dst, &src[..]);
                    let fresh = e.attach(&src, dst).unwrap();
                    assert_ne!(x, fresh);
                    assert_eq!(e.cancel(x), Err(Error::InvalidHandle));
                    assert_eq!(e.enqueue(fresh, &[x.region(0,0,PAGE)]), Err(Error::InvalidHandle));
                    e.retire(fresh).unwrap();
                }
                assert_eq!(e.poll(now+1), Ok(Event::Completed(client, ticket, PAGE)));
            }
            assert_eq!(&*e.retire(y).unwrap(), &src[..]);
            assert_eq!(e.poll(6), Ok(Event::Idle));
        }
    }

    #[test]
    fn cancellation_yields_unused_credit_even_after_refill() {
        let src = vec![7; P];
        let mut a = vec![0; P];
        let mut b = vec![0; P];
        let mut e = Engine::new(Profile::IntelGen8Blt, 1, 5).unwrap();
        let x = e.attach_weighted(&src, &mut a, 8).unwrap();
        let y = e.attach(&src, &mut b).unwrap();
        e.enqueue(x, &[x.region(0,0,PAGE); 8]).unwrap();
        e.enqueue(y, &[y.region(0,0,PAGE)]).unwrap();
        assert!(matches!(e.poll(0), Ok(Event::Submitted(id, _) ) if id == x));
        assert_eq!(e.cancel(x), Ok(7));
        e.enqueue(x, &[x.region(0,0,PAGE)]).unwrap();
        assert!(matches!(e.poll(1), Ok(Event::Completed(..))));
        assert!(matches!(e.poll(1), Ok(Event::Submitted(id, _) ) if id == y));
    }

    #[test]
    fn bandwidth_waits_and_cancelled_arrivals_are_independent() {
        for profile in PROFILES {
            let src = vec![9; P*3];
            let mut a = vec![0; P*3];
            let mut b = vec![0; P];
            assert!(matches!(Engine::with_bandwidth(profile, 1, 0, 6), Err(Error::Range)));
            let mut e = Engine::with_bandwidth(profile, 1, PAGE*2, 6).unwrap();
            let x = e.attach(&src, &mut a).unwrap();
            let y = e.attach(&src, &mut b).unwrap();
            e.enqueue(x, &[x.region(0,0,PAGE*3), x.region(0,0,PAGE)]).unwrap();
            e.enqueue(y, &[y.region(0,0,PAGE)]).unwrap();
            assert!(matches!(e.poll(1), Ok(Event::Submitted(..))));
            assert_eq!(e.poll(3), Ok(Event::Waiting));
            assert_eq!(e.cancel(y), Ok(1));
            e.enqueue(y, &[y.region(0,0,PAGE)]).unwrap();
            assert!(matches!(e.poll(4), Ok(Event::Completed(..))));
            assert!(matches!(e.poll(4), Ok(Event::Submitted(..))));
            assert!(matches!(e.poll(6), Ok(Event::Completed(..))));
            assert!(matches!(e.poll(6), Ok(Event::Submitted(..))));
            assert!(matches!(e.poll(8), Ok(Event::Completed(..))));
            assert_eq!(e.statistics(x), Ok(Statistics { dispatched: 2, completed: 2,
                bytes: PAGE*4, wait_ms: 7, max_wait_ms: 6, cancelled: 0 }));
            assert_eq!(e.statistics(y), Ok(Statistics { dispatched: 1, completed: 1,
                bytes: PAGE, wait_ms: 1, max_wait_ms: 1, cancelled: 1 }));
        }
    }

    #[test]
    fn timeout_stops_other_clients_without_late_writes() {
        let src = vec![7; P];
        let mut a = vec![1; P];
        let mut b = vec![2; P];
        let mut e = Engine::new(Profile::AmdSdma52, 5, 5).unwrap();
        let x = e.attach(&src, &mut a).unwrap();
        let y = e.attach(&src, &mut b).unwrap();
        for c in [x,y] { e.enqueue(c, &[c.region(0,0,PAGE)]).unwrap(); }
        assert!(matches!(e.poll(0), Ok(Event::Submitted(..))));
        assert_eq!(e.poll(5), Err(Error::Lost));
        assert_eq!(e.statistics(x).unwrap(), Statistics { dispatched: 1, ..Statistics::default() });
        assert_eq!(e.statistics(y).unwrap(), Statistics::default());
        assert_eq!(e.retire(y), Err(Error::Lost));
        assert_eq!(e.poll(100), Err(Error::Lost));
        assert_eq!(e.enqueue(y, &[y.region(0,0,PAGE)]), Err(Error::Lost));
        assert!(e.output(x).unwrap().iter().all(|&v| v == 1));
        assert!(e.output(y).unwrap().iter().all(|&v| v == 2));
    }

    #[test]
    fn malformed_geometry_and_out_of_bounds_are_rejected() {
        for profile in PROFILES {
            let mut packet = super::super::packets::lower(profile, SRC, DST, PAGE);
            assert!(ranges(&packet, P, P-1).is_none());
            assert!(ranges(&packet, P-1, P).is_none());
            match &mut packet {
                Packet::AmdSdma52(w) => w[1] = u32::MAX,
                Packet::IntelGen8Blt(w) => w[7] = 0,
                Packet::NvidiaTuringCopy(w) => w[8].value = 0,
            }
            assert!(ranges(&packet, P, P).is_none());
        }
    }
}
