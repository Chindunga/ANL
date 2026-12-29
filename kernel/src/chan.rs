//! Channels (ABI 1.6): kernel objects with two endpoints. A process refers to an endpoint through a handle, a
//! small number in its own handle table. A message is up to `CHAN_MSG_MAX` bytes and may carry up to
//! `CHAN_HANDLES_MAX` handles, which move from the sender's table to the receiver's (capability transfer).
//! Each direction queues up to `CHAN_DEPTH` messages. When one endpoint is closed (or its process ends), the
//! other side reads what is left and then gets `Pipe`.
//!
//! ABI 1.7 adds two more kinds on the same handles. A pipe is a one-way byte stream: side 0 writes, side 1
//! reads, a read takes whatever bytes are there (up to the buffer), and a write takes as many as fit. A local
//! socket listener has a name in a kernel namespace; `connect` makes a byte-stream channel in both directions,
//! keeps one end and queues the other on the listener, where `accept` takes it with the connector's pid and uid.
//!
//! Queued bytes are charged to the user who wrote them (ABI 1.18): `IPC_USER_BYTES` for each account,
//! `IPC_BYTES_MAX` for the whole system; a write past either gets `Again`, like a full queue, and the bytes are
//! paid back when they are read or dropped. A message costs its length plus `IPC_MSG_COST`.
//!
//! The tables are keyed by process group (the pid of the process; its threads share the table). All state sits
//! under one lock, taken inside the scheduler lock.
use crate::proc::sysabi::{self, Errno};
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use crate::klock::Mutex;
#[path = "chan_ticket.rs"]
mod ticket;

/// What a handle refers to: one end (0 or 1) of a channel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct End { pub chan: u32, pub side: u8 }

struct Msg { data: Vec<u8>, ends: Vec<End>, payer: u32 }
/// A connection waiting on a listener: the server's end, and the connector's pid and uid.
struct Pending { end: End, pid: u32, uid: u32 }
enum Kind {
    /// Messages with handles (ABI 1.6).
    Msg,
    /// Bytes; `oneway` for a pipe (side 0 writes, side 1 reads).
    Stream { oneway: bool },
    /// A named local socket listener; only side 0 exists.
    Listen { name: Vec<u8>, owner: u32, public: bool, pending: VecDeque<Pending> },
}
/// `uid` made the channel (the connector for a socket connection): it counts against that user's quota.
/// `pay` says who wrote the bytes queued in each direction of a byte stream, oldest first.
struct Chan { q: [VecDeque<Msg>; 2], s: [VecDeque<u8>; 2], pay: [VecDeque<(u32, usize)>; 2], bytes: [usize; 2], open: [bool; 2], kind: Kind, uid: u32 }

impl Chan {
    fn new(kind: Kind, uid: u32) -> Chan {
        let one = matches!(kind, Kind::Listen { .. });
        Chan { q: [VecDeque::new(), VecDeque::new()], s: [VecDeque::new(), VecDeque::new()], pay: [VecDeque::new(), VecDeque::new()], bytes: [0, 0], open: [true, !one], kind, uid }
    }
}

/// `held`: bytes queued by each user; `total`: by everyone; `refused`: writes turned away by the budget.
struct State { chans: BTreeMap<u32, Chan>, tables: BTreeMap<u32, Vec<Option<End>>>, names: BTreeMap<Vec<u8>, u32>, next: u32,
               held: BTreeMap<u32, usize>, total: usize, refused: u64, peak: usize }
static ST: Mutex<State> = Mutex::new(State { chans: BTreeMap::new(), tables: BTreeMap::new(), names: BTreeMap::new(), next: 1,
                                             held: BTreeMap::new(), total: 0, refused: 0, peak: 0 });

/// How many of `want` bytes user `uid` may still queue (accounts from uid 1000 have their own budget; the
/// admin, the services and the kernel only the system's).
fn budget(st: &State, uid: u32) -> usize {
    let sys = sysabi::IPC_BYTES_MAX.saturating_sub(st.total);
    if uid >= FIRST_USER_UID { sys.min(sysabi::IPC_USER_BYTES.saturating_sub(st.held.get(&uid).copied().unwrap_or(0))) } else { sys }
}
fn charge(st: &mut State, uid: u32, n: usize) {
    if n == 0 { return; }
    *st.held.entry(uid).or_insert(0) += n;
    st.total += n;
    st.peak = st.peak.max(st.total);
}
fn refund(held: &mut BTreeMap<u32, usize>, total: &mut usize, uid: u32, n: usize) {
    if let Some(h) = held.get_mut(&uid) { *h = h.saturating_sub(n); if *h == 0 { held.remove(&uid); } }
    *total = total.saturating_sub(n);
}
/// Pays back `n` bytes taken from the front of a stream direction's queue.
fn refund_stream(held: &mut BTreeMap<u32, usize>, total: &mut usize, pay: &mut VecDeque<(u32, usize)>, mut n: usize) {
    while n > 0 {
        let Some(front) = pay.front_mut() else { break };
        let k = n.min(front.1);
        refund(held, total, front.0, k);
        front.1 -= k; n -= k;
        if front.1 == 0 { pay.pop_front(); }
    }
}

/// The process group whose IPC is traced to the serial log (`ipc trace <pid>`; 0: none), and how many handles
/// have moved between processes through channels since boot.
pub static TRACE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static MOVED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
fn traced(group: u32) -> bool { group != 0 && TRACE.load(core::sync::atomic::Ordering::Relaxed) == group }

/// Connections one listener may hold before `connect` gets `Again`.
pub const BACKLOG: usize = 8;

/// Bytes one direction of a channel may hold.
const QUEUE_BYTES: usize = 64 * 1024;

fn table(st: &mut State, group: u32) -> &mut Vec<Option<End>> { st.tables.entry(group).or_default() }

fn install(st: &mut State, group: u32, e: End) -> Result<u32, Errno> {
    let t = table(st, group);
    if let Some(i) = t.iter().position(|x| x.is_none()) { t[i] = Some(e); return Ok(i as u32); }
    if t.len() >= sysabi::HANDLES_MAX { return Err(Errno::NoMem); }
    t.try_reserve(1).map_err(|_| Errno::NoMem)?;
    t.push(Some(e));
    Ok(t.len() as u32 - 1)
}

fn get(st: &State, group: u32, h: u32) -> Result<End, Errno> {
    st.tables.get(&group).and_then(|t| t.get(h as usize).copied().flatten()).ok_or(Errno::BadF)
}

/// Closing an endpoint: the peer sees `Pipe` once its queue is empty. Handles still queued towards the closed
/// side are closed with it; a channel with both sides closed is freed. Iterative: a chain of channels each queued
/// inside the next could otherwise nest one call per channel on the kernel stack.
/// Returns every channel touched, including those of ends that were queued inside it, for waking their waiters.
fn close_end(st: &mut State, e: End) -> Vec<u32> {
    let mut work: Vec<End> = Vec::new();
    let mut touched = Vec::new();
    work.push(e);
    while let Some(e) = work.pop() { touched.push(e.chan); close_one(st, e, &mut work); }
    touched
}

fn close_one(st: &mut State, e: End, queued: &mut Vec<End>) {
    let mut name = None;
    let gone = match st.chans.get_mut(&e.chan) {
        Some(c) => {
            if !c.open[e.side as usize] { return; }
            c.open[e.side as usize] = false;
            for m in c.q[e.side as usize].drain(..) { refund(&mut st.held, &mut st.total, m.payer, m.data.len() + sysabi::IPC_MSG_COST); queued.extend(m.ends); }
            c.s[e.side as usize] = VecDeque::new();
            for (uid, n) in c.pay[e.side as usize].drain(..) { refund(&mut st.held, &mut st.total, uid, n); }
            c.bytes[e.side as usize] = 0;
            if let Kind::Listen { name: n, pending, .. } = &mut c.kind {
                // The name goes with the listener; connections not yet accepted are closed (connectors see Pipe).
                name = Some(core::mem::take(n));
                queued.extend(pending.drain(..).map(|p| p.end));
            }
            !c.open[0] && !c.open[1]
        }
        None => false,
    };
    if let Some(n) = name { st.names.remove(&n); }
    if gone {
        if let Some(c) = st.chans.remove(&e.chan) {
            for q in c.q { for m in q { refund(&mut st.held, &mut st.total, m.payer, m.data.len() + sysabi::IPC_MSG_COST); queued.extend(m.ends); } }
            for p in c.pay { for (uid, n) in p { refund(&mut st.held, &mut st.total, uid, n); } }
        }
    }
}

/// Closes every open endpoint that no process can reach: one sent through its own channel, or a ring of
/// channels each carrying the next one's end, once their handles are closed. Such an end could never be read
/// again, and its channel would count against `CHANNELS_MAX` for good. An end is reachable if it is in a handle
/// table, queued for a reachable end, or a connection waiting on a reachable listener.
/// Returns the channels touched, for waking their waiters.
fn collect_unreachable(st: &mut State) -> Vec<u32> {
    let mut seen: alloc::collections::BTreeSet<(u32, u8)> = alloc::collections::BTreeSet::new();
    let mut stack: Vec<End> = st.tables.values().flat_map(|t| t.iter().flatten().copied()).collect();
    while let Some(e) = stack.pop() {
        if !seen.insert((e.chan, e.side)) { continue; }
        let Some(c) = st.chans.get(&e.chan) else { continue };
        for m in &c.q[e.side as usize] { stack.extend(m.ends.iter().copied()); }
        if let Kind::Listen { pending, .. } = &c.kind { stack.extend(pending.iter().map(|p| p.end)); }
    }
    let dead: Vec<End> = st.chans.iter()
        .flat_map(|(&chan, c)| (0..2u8).filter(move |&side| c.open[side as usize]).map(move |side| End { chan, side }))
        .filter(|e| !seen.contains(&(e.chan, e.side)))
        .collect();
    let mut chans = Vec::new();
    for e in dead { chans.extend(close_end(st, e)); }
    chans
}

/// Channels one user account may hold at once (half the system's): accounts start at uid 1000; the admin and
/// the system services (uids below 1000) are held only by the system-wide limit. Without it one user holding
/// live channels could leave none for the services (risk R-17).
pub const USER_CHANNELS: usize = sysabi::CHANNELS_MAX / 2;
pub const FIRST_USER_UID: u32 = 1000;

fn held_by(st: &State, uid: u32) -> usize { st.chans.values().filter(|c| c.uid == uid).count() }

/// Room for one more channel for `uid`, collecting unreachable ones first if a limit is reached.
fn room(st: &mut State, uid: u32) -> Result<(), Errno> {
    let full = |st: &State| st.chans.len() >= sysabi::CHANNELS_MAX || (uid >= FIRST_USER_UID && held_by(st, uid) >= USER_CHANNELS);
    if full(st) { let _ = collect_unreachable(st); }
    if full(st) { Err(Errno::NoMem) } else { Ok(()) }
}

fn new_id(st: &mut State, kind: Kind, uid: u32) -> u32 {
    let mut id = st.next;
    while id == 0 || st.chans.contains_key(&id) { id = id.wrapping_add(1); }
    st.next = id.wrapping_add(1);
    st.chans.insert(id, Chan::new(kind, uid));
    id
}

/// Makes a channel; returns its two handles.
pub fn create(group: u32, uid: u32) -> Result<(u32, u32), Errno> { create_kind(group, uid, false) }
/// Makes a pipe; returns (read handle, write handle).
pub fn pipe(group: u32, uid: u32) -> Result<(u32, u32), Errno> { create_kind(group, uid, true).map(|(w, r)| (r, w)) }

fn create_kind(group: u32, uid: u32, pipe: bool) -> Result<(u32, u32), Errno> {
    let kind = if pipe { Kind::Stream { oneway: true } } else { Kind::Msg };
    create_ends(group, group, uid, kind).map(|(a, b, _)| (a, b))
}
/// A channel between two programs, made in one step: no other thread of either can come between and close an end or take its
/// number for something else. Returns the first one's handle, the second one's, and the channel's id.
pub fn between(group: u32, other: u32, uid: u32) -> Result<(u32, u32, u32), Errno> { create_ends(group, other, uid, Kind::Msg) }

fn create_ends(first: u32, second: u32, uid: u32, kind: Kind) -> Result<(u32, u32, u32), Errno> {
    if crate::faultinj::fail(crate::faultinj::Point::Chan) { return Err(Errno::NoMem); }
    let mut st = ST.lock();
    room(&mut st, uid)?;
    let id = new_id(&mut st, kind, uid);
    let a = install(&mut st, first, End { chan: id, side: 0 });
    let b = a.and_then(|_| install(&mut st, second, End { chan: id, side: 1 }));
    match (a, b) {
        (Ok(a), Ok(b)) => Ok((a, b, id)),
        (a, _) => {
            if let Ok(a) = a { table(&mut st, first)[a as usize] = None; }
            st.chans.remove(&id);
            Err(Errno::NoMem)
        }
    }
}

/// Sends `data` and the handles `hs` (moved out of the sender's table) through handle `h`. Returns the channel
/// id, for waking readers, and the bytes taken: all of them for a message, as many as fit for a stream.
/// `uid` wrote it and pays for the bytes while they are queued (0 for the kernel's own notices).
pub fn write(group: u32, h: u32, data: &[u8], hs: &[u32], uid: u32) -> Result<(u32, usize), Errno> {
    let mut st = ST.lock();
    let e = get(&st, group, h)?;
    let peer = 1 - e.side as usize;
    let room = budget(&st, uid);
    {
        let st = &mut *st;
        let c = st.chans.get_mut(&e.chan).ok_or(Errno::BadF)?;
        match c.kind {
            Kind::Msg => {}
            Kind::Listen { .. } => return Err(Errno::Inval),
            Kind::Stream { oneway } => {
                if oneway && e.side != 0 { return Err(Errno::BadF); }
                if !hs.is_empty() { return Err(Errno::Inval); }
                if !c.open[peer] { return Err(Errno::Pipe); }
                let n = data.len().min(QUEUE_BYTES - c.s[peer].len()).min(room);
                if n == 0 && !data.is_empty() {
                    if room == 0 { st.refused += 1; }
                    return Err(Errno::Again);
                }
                // An empty stream write queues neither bytes nor a payer record.
                if n == 0 { return Ok((e.chan, 0)); }
                c.s[peer].try_reserve(n).map_err(|_| Errno::NoMem)?;
                if !c.pay[peer].back().is_some_and(|p| p.0 == uid) { c.pay[peer].try_reserve(1).map_err(|_| Errno::NoMem)?; }
                c.s[peer].extend(&data[..n]);
                match c.pay[peer].back_mut() { Some(b) if b.0 == uid => b.1 += n, _ => c.pay[peer].push_back((uid, n)) }
                charge(st, uid, n);
                return Ok((e.chan, n));
            }
        }
    }
    if data.len() > sysabi::CHAN_MSG_MAX || hs.len() > sysabi::CHAN_HANDLES_MAX { return Err(Errno::MsgSize); }
    let mut ends = Vec::new();
    ends.try_reserve(hs.len()).map_err(|_| Errno::NoMem)?;
    for (k, &x) in hs.iter().enumerate() {
        // Each handle once, and never the endpoint being written to.
        if x == h || hs[..k].contains(&x) { return Err(Errno::Inval); }
        ends.push(get(&st, group, x)?);
    }
    let c = st.chans.get_mut(&e.chan).ok_or(Errno::BadF)?;
    if !c.open[peer] { return Err(Errno::Pipe); }
    if c.q[peer].len() >= sysabi::CHAN_DEPTH || c.bytes[peer] + data.len() > QUEUE_BYTES { return Err(Errno::Again); }
    let cost = data.len() + sysabi::IPC_MSG_COST;
    if cost > room { st.refused += 1; return Err(Errno::Again); }
    let mut body = Vec::new();
    body.try_reserve_exact(data.len()).map_err(|_| Errno::NoMem)?;
    body.extend_from_slice(data);
    let c = st.chans.get_mut(&e.chan).ok_or(Errno::BadF)?;
    c.q[peer].try_reserve(1).map_err(|_| Errno::NoMem)?;
    c.q[peer].push_back(Msg { data: body, ends, payer: uid });
    c.bytes[peer] += data.len();
    charge(&mut st, uid, cost);
    let t = table(&mut st, group);
    for &x in hs { t[x as usize] = None; }
    if !hs.is_empty() {
        MOVED.fetch_add(hs.len() as u64, core::sync::atomic::Ordering::Relaxed);
        // Moving an end into its own unreachable queue can sever the last reference immediately.
        // The syscall caller wakes channel waiters after any such transfer.
        let _ = collect_unreachable(&mut st);
    }
    // The audit line names the channel ends that moved, not just the sender's handle numbers.
    if traced(group) && !hs.is_empty() {
        let moved: Vec<alloc::string::String> = hs.iter().zip(st.chans.get(&e.chan).and_then(|c| c.q[peer].back()).map(|m| m.ends.clone()).unwrap_or_default())
            .map(|(h, x)| alloc::format!("handle {} (channel {} end {})", h, x.chan, x.side)).collect();
        drop(st);
        crate::serial::write_line(&alloc::format!("ipc: group {} sent {} through channel {} end {}: {}", group, if hs.len() == 1 { "a handle" } else { "handles" }, e.chan, e.side, moved.join(", ")));
    }
    Ok((e.chan, data.len()))
}

/// What `read` found.
pub enum Read { Msg(Vec<u8>, Vec<u32>), Empty, Closed }

/// Takes the next message for handle `h` if it fits in `cap` bytes and `hcap` handles (else `MsgSize`, and it
/// stays queued). Its handles are installed in the reader's table.
pub fn read(group: u32, h: u32, cap: usize, hcap: usize) -> Result<Read, Errno> {
    let mut st = ST.lock();
    let st = &mut *st;
    let e = get(&st, group, h)?;
    let side = e.side as usize;
    {
        let c = st.chans.get_mut(&e.chan).ok_or(Errno::BadF)?;
        match c.kind {
            Kind::Msg => {}
            Kind::Listen { .. } => return Err(Errno::Inval),
            Kind::Stream { oneway } => {
                if oneway && side != 1 { return Err(Errno::BadF); }
                if c.s[side].is_empty() { return Ok(if c.open[1 - side] { Read::Empty } else { Read::Closed }); }
                let n = cap.min(c.s[side].len());
                let mut v = Vec::new();
                v.try_reserve_exact(n).map_err(|_| Errno::NoMem)?;
                v.extend(c.s[side].drain(..n));
                refund_stream(&mut st.held, &mut st.total, &mut c.pay[side], n);
                return Ok(Read::Msg(v, Vec::new()));
            }
        }
    }
    let (len, need) = {
        let c = st.chans.get(&e.chan).ok_or(Errno::BadF)?;
        match c.q[side].front() { Some(m) => (m.data.len(), m.ends.len()), None => return Ok(if c.open[1 - side] { Read::Empty } else { Read::Closed }) }
    };
    if len > cap || need > hcap { return Err(Errno::MsgSize); }
    // Room in the reader's table for every handle first, so nothing is lost half way.
    let (free, have) = st.tables.get(&group).map_or((0, 0), |t| (t.iter().filter(|x| x.is_none()).count(), t.len()));
    if free + sysabi::HANDLES_MAX.saturating_sub(have) < need { return Err(Errno::NoMem); }
    let mut hs = Vec::new();
    // Reserve both the return vector and every new table slot BEFORE removing the message.
    // A failed allocation must not consume data, refund the charge or lose capabilities.
    hs.try_reserve_exact(need).map_err(|_| Errno::NoMem)?;
    if need > free { table(st, group).try_reserve(need - free).map_err(|_| Errno::NoMem)?; }
    let c = st.chans.get_mut(&e.chan).unwrap();
    let m = c.q[side].pop_front().unwrap();
    c.bytes[side] -= m.data.len();
    refund(&mut st.held, &mut st.total, m.payer, m.data.len() + sysabi::IPC_MSG_COST);
    if need != 0 {
        let t = table(st, group);
        for &x in &m.ends {
            if let Some(i) = t.iter().position(|v| v.is_none()) { t[i] = Some(x); hs.push(i as u32); }
            else { t.push(Some(x)); hs.push(t.len() as u32 - 1); }
        }
    }
    if traced(group) && !hs.is_empty() {
        let got: Vec<alloc::string::String> = hs.iter().zip(&m.ends).map(|(h, x)| alloc::format!("channel {} end {} as handle {}", x.chan, x.side, h)).collect();
        crate::serial::write_line(&alloc::format!("ipc: group {} received through channel {} end {}: {}", group, e.chan, e.side, got.join(", ")));
    }
    Ok(Read::Msg(m.data, hs))
}

/// Whether handle `h` has something to report to a waiter: a message or bytes to read, or a closed peer; room
/// for the write end of a pipe; a connection for a listener. None if it is no handle.
pub fn ready(group: u32, h: u32) -> Option<bool> {
    let st = ST.lock();
    let e = get(&st, group, h).ok()?;
    let c = st.chans.get(&e.chan)?;
    let (side, peer) = (e.side as usize, 1 - e.side as usize);
    Some(match &c.kind {
        Kind::Msg => !c.q[side].is_empty() || !c.open[peer],
        Kind::Stream { oneway: true } if side == 0 => c.s[peer].len() < QUEUE_BYTES || !c.open[peer],
        Kind::Stream { .. } => !c.s[side].is_empty() || !c.open[peer],
        Kind::Listen { pending, .. } => !pending.is_empty(),
    })
}

/// Whether handle `h` is a byte stream (a pipe or a socket connection), whose writes may be partial.
pub fn is_stream(group: u32, h: u32) -> bool {
    let st = ST.lock();
    get(&st, group, h).ok().and_then(|e| st.chans.get(&e.chan)).is_some_and(|c| matches!(c.kind, Kind::Stream { .. }))
}

/// Whether handle `h` is an end of a message channel (not a pipe, connection or listener).
pub fn is_message(group: u32, h: u32) -> bool {
    let st = ST.lock();
    get(&st, group, h).ok().and_then(|e| st.chans.get(&e.chan)).is_some_and(|c| matches!(c.kind, Kind::Msg))
}

/// Largest local socket name.
pub const NAME_MAX: usize = 64;

/// Makes a listener named `name` owned by `uid`; `public` lets every user connect (otherwise the owner's
/// processes and the admin). Returns its handle.
pub fn listen(group: u32, uid: u32, name: &[u8], public: bool) -> Result<u32, Errno> {
    if name.is_empty() || name.len() > NAME_MAX || name.contains(&0) { return Err(Errno::Inval); }
    let mut st = ST.lock();
    if st.names.contains_key(name) { return Err(Errno::Exist); }
    room(&mut st, uid)?;
    let mut key = Vec::new();
    key.try_reserve_exact(name.len()).map_err(|_| Errno::NoMem)?;
    key.extend_from_slice(name);
    let id = new_id(&mut st, Kind::Listen { name: key.clone(), owner: uid, public, pending: VecDeque::new() }, uid);
    match install(&mut st, group, End { chan: id, side: 0 }) {
        Ok(h) => { st.names.insert(key, id); Ok(h) }
        Err(e) => { st.chans.remove(&id); Err(e) }
    }
}

/// Connects to the listener `name`: makes a two-way byte stream, keeps one end in the caller's table and
/// queues the other on the listener. Returns (the caller's handle, the listener's channel, for waking it).
pub fn connect(group: u32, pid: u32, uid: u32, name: &[u8]) -> Result<(u32, u32), Errno> {
    let mut st = ST.lock();
    let &lid = st.names.get(name).ok_or(Errno::NoEnt)?;
    match &st.chans.get(&lid).ok_or(Errno::NoEnt)?.kind {
        Kind::Listen { owner, public, pending, .. } => {
            if !*public && uid != 0 && uid != *owner { return Err(Errno::Acces); }
            if pending.len() >= BACKLOG { return Err(Errno::Again); }
        }
        _ => return Err(Errno::NoEnt),
    }
    room(&mut st, uid)?;
    // Collection can remove an unreachable named listener. Do not return an orphan connection.
    if st.names.get(name) != Some(&lid) { return Err(Errno::NoEnt); }
    let id = new_id(&mut st, Kind::Stream { oneway: false }, uid);
    let h = match install(&mut st, group, End { chan: id, side: 0 }) { Ok(h) => h, Err(e) => { st.chans.remove(&id); return Err(e); } };
    if let Some(Chan { kind: Kind::Listen { pending, .. }, .. }) = st.chans.get_mut(&lid) {
        if pending.try_reserve(1).is_err() { table(&mut st, group)[h as usize] = None; st.chans.remove(&id); return Err(Errno::NoMem); }
        pending.push_back(Pending { end: End { chan: id, side: 1 }, pid, uid });
    }
    Ok((h, lid))
}

/// Takes the next connection from listener `h`: (its handle, the connector's pid, its uid). `Again` if none.
pub fn accept(group: u32, h: u32) -> Result<(u32, u32, u32), Errno> {
    let mut st = ST.lock();
    let e = get(&st, group, h)?;
    let p = match st.chans.get_mut(&e.chan).map(|c| &mut c.kind) {
        Some(Kind::Listen { pending, .. }) => pending.pop_front().ok_or(Errno::Again)?,
        _ => return Err(Errno::Inval),
    };
    match install(&mut st, group, p.end) {
        Ok(n) => Ok((n, p.pid, p.uid)),
        Err(err) => {
            if let Some(Kind::Listen { pending, .. }) = st.chans.get_mut(&e.chan).map(|c| &mut c.kind) { pending.push_front(p); }
            Err(err)
        }
    }
}

/// The channel a handle refers to (for the wait set).
pub fn chan_of(group: u32, h: u32) -> Option<u32> { get(&ST.lock(), group, h).ok().map(|e| e.chan) }

/// Whether the first end of a channel is still open somewhere.
pub fn first_open(chan: u32) -> bool { ST.lock().chans.get(&chan).is_some_and(|c| c.open[0]) }

/// Closes handle `h`; returns the channels touched, for waking their waiters.
pub fn close(group: u32, h: u32) -> Result<Vec<u32>, Errno> {
    let mut st = ST.lock();
    let e = get(&st, group, h)?;
    table(&mut st, group)[h as usize] = None;
    let mut touched = close_end(&mut st, e);
    // The last handle to a capability cycle may have been closed. Most ordinary closes
    // have no queued capabilities and need no graph walk.
    if st.chans.values().any(|c| c.q.iter().any(|q| q.iter().any(|m| !m.ends.is_empty())) || matches!(&c.kind, Kind::Listen { pending, .. } if !pending.is_empty())) {
        touched.extend(collect_unreachable(&mut st));
    }
    Ok(touched)
}

/// A process ended: closes all its handles. Returns the channels touched.
pub fn close_all(group: u32) -> Vec<u32> {
    let mut st = ST.lock();
    let Some(t) = st.tables.remove(&group) else { return Vec::new() };
    let ends: Vec<End> = t.into_iter().flatten().collect();
    let mut chans: Vec<u32> = Vec::new();
    for e in ends { chans.extend(close_end(&mut st, e)); }
    // Its handles may have been the last way to reach a ring of channels.
    chans.extend(collect_unreachable(&mut st));
    chans
}

/// Captures an endpoint's identity under SCHED when a spawn request is queued.
pub fn handle_ticket(group: u32, h: u32) -> Option<u64> {
    get(&ST.lock(), group, h).ok().map(|e| ticket::encode(h, e.chan, e.side))
}

/// Moves exactly the requested endpoint to a held child's table. Return the channel to wake waiters.
pub fn give_ticket(from: u32, token: u64, to: u32) -> Result<u32, Errno> {
    let mut st = ST.lock();
    let (h, chan, side) = ticket::decode(token);
    let e = get(&st, from, h)?;
    if e != (End { chan, side }) { return Err(Errno::BadF); }
    // A newly held child has an empty table; it must receive handle 0.
    if st.tables.get(&to).is_some_and(|t| t.iter().any(Option::is_some)) { return Err(Errno::Again); }
    install(&mut st, to, e)?;
    table(&mut st, from)[h as usize] = None;
    Ok(chan)
}

/// (channels, handles, queued messages, named listeners) in the system.
pub fn stats() -> (usize, usize, usize, usize) {
    let st = ST.lock();
    (st.chans.len(), st.tables.values().map(|t| t.iter().flatten().count()).sum(), st.chans.values().map(|c| c.q[0].len() + c.q[1].len()).sum(), st.names.len())
}

/// Lines for the `ipc` command: what the channels hold, the byte budget and who uses it.
pub fn report() -> Vec<alloc::string::String> {
    use alloc::format;
    let st = ST.lock();
    let queued: usize = st.chans.values().map(|c| c.q[0].len() + c.q[1].len()).sum();
    let streams = st.chans.values().filter(|c| matches!(c.kind, Kind::Stream { .. })).count();
    let mut v = alloc::vec![
        format!("  channels {} of {} ({} byte streams, {} named listeners), handles {}", st.chans.len(), sysabi::CHANNELS_MAX, streams, st.names.len(),
            st.tables.values().map(|t| t.iter().flatten().count()).sum::<usize>()),
        format!("  queued   {} message(s), {} bytes of {} (peak {}); each account at most {}", queued, st.total, sysabi::IPC_BYTES_MAX, st.peak, sysabi::IPC_USER_BYTES),
        format!("  refused  {} write(s) over the byte budget (Again)", st.refused),
        format!("  moved    {} handle(s) between processes since boot", MOVED.load(core::sync::atomic::Ordering::Relaxed)),
    ];
    let mut top: Vec<(u32, usize)> = st.held.iter().map(|(u, b)| (*u, *b)).collect();
    top.sort_by(|a, b| b.1.cmp(&a.1));
    for (uid, b) in top.iter().take(5) { v.push(format!("  uid {:<6} {} bytes queued", uid, b)); }
    v
}

/// (bytes queued, writes refused by the budget), for tests and the trace.
pub fn budget_stats() -> (usize, u64) { let st = ST.lock(); (st.total, st.refused) }
