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
//! The tables are keyed by process group (the pid of the process; its threads share the table). All state sits
//! under one lock, taken inside the scheduler lock.
use crate::proc::sysabi::{self, Errno};
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use crate::klock::Mutex;

/// What a handle refers to: one end (0 or 1) of a channel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct End { pub chan: u32, pub side: u8 }

struct Msg { data: Vec<u8>, ends: Vec<End> }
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
struct Chan { q: [VecDeque<Msg>; 2], s: [VecDeque<u8>; 2], bytes: [usize; 2], open: [bool; 2], kind: Kind, uid: u32 }

impl Chan {
    fn new(kind: Kind, uid: u32) -> Chan {
        let one = matches!(kind, Kind::Listen { .. });
        Chan { q: [VecDeque::new(), VecDeque::new()], s: [VecDeque::new(), VecDeque::new()], bytes: [0, 0], open: [true, !one], kind, uid }
    }
}

struct State { chans: BTreeMap<u32, Chan>, tables: BTreeMap<u32, Vec<Option<End>>>, names: BTreeMap<Vec<u8>, u32>, next: u32 }
static ST: Mutex<State> = Mutex::new(State { chans: BTreeMap::new(), tables: BTreeMap::new(), names: BTreeMap::new(), next: 1 });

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
fn close_end(st: &mut State, e: End) {
    let mut work: Vec<End> = Vec::new();
    work.push(e);
    while let Some(e) = work.pop() { close_one(st, e, &mut work); }
}

fn close_one(st: &mut State, e: End, queued: &mut Vec<End>) {
    let mut name = None;
    let gone = match st.chans.get_mut(&e.chan) {
        Some(c) => {
            if !c.open[e.side as usize] { return; }
            c.open[e.side as usize] = false;
            for m in c.q[e.side as usize].drain(..) { queued.extend(m.ends); }
            c.s[e.side as usize] = VecDeque::new();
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
        if let Some(c) = st.chans.remove(&e.chan) { for q in c.q { for m in q { queued.extend(m.ends); } } }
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
    let chans = dead.iter().map(|e| e.chan).collect();
    for e in dead { close_end(st, e); }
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
    if crate::faultinj::fail(crate::faultinj::Point::Chan) { return Err(Errno::NoMem); }
    let mut st = ST.lock();
    room(&mut st, uid)?;
    let id = new_id(&mut st, if pipe { Kind::Stream { oneway: true } } else { Kind::Msg }, uid);
    let a = install(&mut st, group, End { chan: id, side: 0 });
    let b = a.and_then(|_| install(&mut st, group, End { chan: id, side: 1 }));
    match (a, b) {
        (Ok(a), Ok(b)) => Ok((a, b)),
        (a, _) => {
            if let Ok(a) = a { table(&mut st, group)[a as usize] = None; }
            st.chans.remove(&id);
            Err(Errno::NoMem)
        }
    }
}

/// Sends `data` and the handles `hs` (moved out of the sender's table) through handle `h`. Returns the channel
/// id, for waking readers, and the bytes taken: all of them for a message, as many as fit for a stream.
pub fn write(group: u32, h: u32, data: &[u8], hs: &[u32]) -> Result<(u32, usize), Errno> {
    let mut st = ST.lock();
    let e = get(&st, group, h)?;
    let peer = 1 - e.side as usize;
    {
        let c = st.chans.get_mut(&e.chan).ok_or(Errno::BadF)?;
        match c.kind {
            Kind::Msg => {}
            Kind::Listen { .. } => return Err(Errno::Inval),
            Kind::Stream { oneway } => {
                if oneway && e.side != 0 { return Err(Errno::BadF); }
                if !hs.is_empty() { return Err(Errno::Inval); }
                if !c.open[peer] { return Err(Errno::Pipe); }
                let n = data.len().min(QUEUE_BYTES - c.s[peer].len());
                if n == 0 && !data.is_empty() { return Err(Errno::Again); }
                c.s[peer].try_reserve(n).map_err(|_| Errno::NoMem)?;
                c.s[peer].extend(&data[..n]);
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
    let mut body = Vec::new();
    body.try_reserve_exact(data.len()).map_err(|_| Errno::NoMem)?;
    body.extend_from_slice(data);
    c.q[peer].push_back(Msg { data: body, ends });
    c.bytes[peer] += data.len();
    let t = table(&mut st, group);
    for &x in hs { t[x as usize] = None; }
    Ok((e.chan, data.len()))
}

/// What `read` found.
pub enum Read { Msg(Vec<u8>, Vec<u32>), Empty, Closed }

/// Takes the next message for handle `h` if it fits in `cap` bytes and `hcap` handles (else `MsgSize`, and it
/// stays queued). Its handles are installed in the reader's table.
pub fn read(group: u32, h: u32, cap: usize, hcap: usize) -> Result<Read, Errno> {
    let mut st = ST.lock();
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
    let c = st.chans.get_mut(&e.chan).unwrap();
    let m = c.q[side].pop_front().unwrap();
    c.bytes[side] -= m.data.len();
    let mut hs = Vec::new();
    for x in m.ends { hs.push(install(&mut st, group, x).unwrap_or(u32::MAX)); }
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

/// Closes handle `h`; returns the channel, for waking the peer.
pub fn close(group: u32, h: u32) -> Result<u32, Errno> {
    let mut st = ST.lock();
    let e = get(&st, group, h)?;
    table(&mut st, group)[h as usize] = None;
    close_end(&mut st, e);
    Ok(e.chan)
}

/// A process ended: closes all its handles. Returns the channels touched.
pub fn close_all(group: u32) -> Vec<u32> {
    let mut st = ST.lock();
    let Some(t) = st.tables.remove(&group) else { return Vec::new() };
    let ends: Vec<End> = t.into_iter().flatten().collect();
    let mut chans: Vec<u32> = ends.iter().map(|e| e.chan).collect();
    for e in ends { close_end(&mut st, e); }
    // Its handles may have been the last way to reach a ring of channels.
    chans.extend(collect_unreachable(&mut st));
    chans
}

/// Moves handle `h` of `from` into the table of the new process `to`; returns its number there.
pub fn give(from: u32, h: u32, to: u32) -> Result<u32, Errno> {
    let mut st = ST.lock();
    let e = get(&st, from, h)?;
    let n = install(&mut st, to, e)?;
    table(&mut st, from)[h as usize] = None;
    Ok(n)
}

/// (channels, handles, queued messages, named listeners) in the system.
pub fn stats() -> (usize, usize, usize, usize) {
    let st = ST.lock();
    (st.chans.len(), st.tables.values().map(|t| t.iter().flatten().count()).sum(), st.chans.values().map(|c| c.q[0].len() + c.q[1].len()).sum(), st.names.len())
}
