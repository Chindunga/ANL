//! Channels (ABI 1.6): kernel objects with two endpoints. A process refers to an endpoint through a handle, a
//! small number in its own handle table. A message is up to `CHAN_MSG_MAX` bytes and may carry up to
//! `CHAN_HANDLES_MAX` handles, which move from the sender's table to the receiver's (capability transfer).
//! Each direction queues up to `CHAN_DEPTH` messages. When one endpoint is closed (or its process ends), the
//! other side reads what is left and then gets `Pipe`.
//!
//! The tables are keyed by process group (the pid of the process; its threads share the table). All state sits
//! under one lock, taken inside the scheduler lock.
use crate::proc::sysabi::{self, Errno};
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use spin::Mutex;

/// What a handle refers to: one end (0 or 1) of a channel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct End { pub chan: u32, pub side: u8 }

struct Msg { data: Vec<u8>, ends: Vec<End> }
struct Chan { q: [VecDeque<Msg>; 2], bytes: [usize; 2], open: [bool; 2] }

struct State { chans: BTreeMap<u32, Chan>, tables: BTreeMap<u32, Vec<Option<End>>>, next: u32 }
static ST: Mutex<State> = Mutex::new(State { chans: BTreeMap::new(), tables: BTreeMap::new(), next: 1 });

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
/// side are closed with it; a channel with both sides closed is freed.
fn close_end(st: &mut State, e: End) {
    let mut queued: Vec<End> = Vec::new();
    let gone = match st.chans.get_mut(&e.chan) {
        Some(c) => {
            c.open[e.side as usize] = false;
            for m in c.q[e.side as usize].drain(..) { queued.extend(m.ends); }
            c.bytes[e.side as usize] = 0;
            !c.open[0] && !c.open[1]
        }
        None => false,
    };
    if gone {
        if let Some(c) = st.chans.remove(&e.chan) { for q in c.q { for m in q { queued.extend(m.ends); } } }
    }
    for q in queued { close_end(st, q); }
}

/// Makes a channel; returns its two handles.
pub fn create(group: u32) -> Result<(u32, u32), Errno> {
    let mut st = ST.lock();
    if st.chans.len() >= sysabi::CHANNELS_MAX { return Err(Errno::NoMem); }
    let id = st.next;
    st.next = st.next.wrapping_add(1).max(1);
    st.chans.insert(id, Chan { q: [VecDeque::new(), VecDeque::new()], bytes: [0, 0], open: [true, true] });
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
/// id, for waking readers.
pub fn write(group: u32, h: u32, data: &[u8], hs: &[u32]) -> Result<u32, Errno> {
    let mut st = ST.lock();
    let e = get(&st, group, h)?;
    if data.len() > sysabi::CHAN_MSG_MAX || hs.len() > sysabi::CHAN_HANDLES_MAX { return Err(Errno::MsgSize); }
    let mut ends = Vec::new();
    ends.try_reserve(hs.len()).map_err(|_| Errno::NoMem)?;
    for (k, &x) in hs.iter().enumerate() {
        // Each handle once, and never the endpoint being written to.
        if x == h || hs[..k].contains(&x) { return Err(Errno::Inval); }
        ends.push(get(&st, group, x)?);
    }
    let peer = 1 - e.side as usize;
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
    Ok(e.chan)
}

/// What `read` found.
pub enum Read { Msg(Vec<u8>, Vec<u32>), Empty, Closed }

/// Takes the next message for handle `h` if it fits in `cap` bytes and `hcap` handles (else `MsgSize`, and it
/// stays queued). Its handles are installed in the reader's table.
pub fn read(group: u32, h: u32, cap: usize, hcap: usize) -> Result<Read, Errno> {
    let mut st = ST.lock();
    let e = get(&st, group, h)?;
    let side = e.side as usize;
    let (len, need, peer_open) = {
        let c = st.chans.get(&e.chan).ok_or(Errno::BadF)?;
        match c.q[side].front() { Some(m) => (m.data.len(), m.ends.len(), true), None => return Ok(if c.open[1 - side] { Read::Empty } else { Read::Closed }) }
    };
    let _ = peer_open;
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

/// Whether handle `h` has something to report to a waiter: a message, or a closed peer. None if it is no handle.
pub fn ready(group: u32, h: u32) -> Option<bool> {
    let st = ST.lock();
    let e = get(&st, group, h).ok()?;
    let c = st.chans.get(&e.chan)?;
    Some(!c.q[e.side as usize].is_empty() || !c.open[1 - e.side as usize])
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
    let chans = ends.iter().map(|e| e.chan).collect();
    for e in ends { close_end(&mut st, e); }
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

/// (channels, handles, queued messages) in the system.
pub fn stats() -> (usize, usize, usize) {
    let st = ST.lock();
    (st.chans.len(), st.tables.values().map(|t| t.iter().flatten().count()).sum(), st.chans.values().map(|c| c.q[0].len() + c.q[1].len()).sum())
}
