//! The update port: the kernel's side of the daemon that fetches new versions (`updaterd`, see `abi/updateipc.rs`).
//!
//! `updaterd` asks the server an administrator named, and says what it found. The kernel tells it what is installed here
//! and keeps what it brings (`aush::updates`): only files that the signed list names, and whose own signature is good.
//! initd starts `updaterd`; without it nothing is fetched, and packages come from the other catalogs as before.
use crate::proc::{self, sysabi};
use crate::{serial, settings};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use apppkg::updates::{Auto, FILE_MAX, SYSTEM_FILE, SYSTEM_NAME};
use core::mem::offset_of;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

#[path = "../../abi/updateipc.rs"]
#[allow(dead_code)]
pub mod ipc;

pub const UPDATE_UID: u32 = 911;
/// The daemon's heap (8 MiB at most), the facts, the file on its way (32 MiB at most) and a list, with room to spare.
const MAP_LIMIT_PAGES: u64 = 12_288;
const START_WAIT_MS: u64 = 3_000;
/// Without an IPv4 address the network may have only IPv6; after this the server is asked all the same.
const NO_IPV4_MS: u64 = 60_000;
/// Names in a note to a person, at most.
const NAMED_MAX: usize = 4;

fn now_ms() -> u64 { crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10 }

/// The lock rule: `PORT` is a leaf (docs/KERNEL-INVARIANTS.md §1). `poll` copies what it needs and lets go before it calls
/// anything.
struct Port {
    pid: u32,
    ctl: u64,
    facts: u64,
    /// The last facts written, and what they said: the server (none while the network is down), who was there, and whether
    /// their files were open.
    written: u32,
    said: (String, u32, bool),
    /// The facts have to be written anew.
    stale: bool,
    offer: u32,
    /// What it does now (empty: nothing); then when the server is asked next, and what went wrong.
    doing: String,
    next_ms: u64,
    why: String,
    /// Something new came since the person was told last.
    came: bool,
    notes: Vec<aush::updates::Note>,
}
const NONE: Port = Port { pid: 0, ctl: 0, facts: 0, written: 0, said: (String::new(), 0, false), stale: true, offer: 0, doing: String::new(), next_ms: 0, why: String::new(), came: false, notes: Vec::new() };
static PORT: crate::klock::Mutex<Port> = crate::klock::Mutex::new(NONE);
/// An `updaterd` initd started that the main loop has not taken over yet (0: none).
static PENDING: AtomicU32 = AtomicU32::new(0);

/// There may be something to install that nobody asks for (`install_unasked`): since the start, and whenever something
/// came, somebody else signed in, or an administrator chose otherwise.
static UNASKED: AtomicBool = AtomicBool::new(true);
/// Programs that ran when they were to be renewed, looked at again after a while.
const BUSY_MS: u64 = if crate::TEST_SERIAL { 2_000 } else { 60_000 };
pub fn look_again() { UNASKED.store(true, Ordering::Relaxed); }

pub fn pid() -> u32 { PORT.lock().pid }

/// initd starts `updaterd` (its `updaterd` unit): created held, under its own account and sandbox; the main loop hands it
/// its start message on the next pass. A running one is the one a restarted initd gets.
pub fn spawn_for_init() -> Result<u32, String> {
    let running = pid();
    if running != 0 && proc::alive(running) {
        serial::write_line(&format!("[ ok ] updates: initd took over the running updaterd (pid {})", running));
        return Ok(running);
    }
    let pending = PENDING.load(Ordering::Relaxed);
    if pending != 0 && proc::alive(pending) { return Ok(pending); }
    let image = crate::PROGRAMS.iter().find(|(n, _)| *n == "updaterd").map(|(_, i)| *i).ok_or_else(|| String::from("updaterd is not installed"))?;
    let pid = proc::spawn_held("updaterd", image, UPDATE_UID, "update")?;
    // Files for the call itself only: the update account has none (see `calls::net_service`).
    proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC | sysabi::ALLOW_FILES | sysabi::ALLOW_NET, None);
    proc::set_map_limit(pid, MAP_LIMIT_PAGES);
    proc::mark_port(pid);
    PENDING.store(pid, Ordering::Relaxed);
    Ok(pid)
}

fn get32(pid: u32, ctl: u64, off: usize) -> Option<u32> {
    let mut b = [0u8; 4];
    proc::peek_at(pid, ctl, off as u64, &mut b).then(|| u32::from_le_bytes(b))
}
fn get64(pid: u32, ctl: u64, off: usize) -> Option<u64> {
    let mut b = [0u8; 8];
    proc::peek_at(pid, ctl, off as u64, &mut b).then(|| u64::from_le_bytes(b))
}
fn put32(pid: u32, ctl: u64, off: usize, v: u32) -> bool { proc::poke_at(pid, ctl, off as u64, &v.to_le_bytes()) }

/// Sends the start message and waits for the control block. Called without the `PORT` lock (the wait dozes).
fn handshake(pid: u32) -> Result<(u64, u64), String> {
    if !proc::kernel_send(pid, &[ipc::MSG_START]) { return Err(String::from("it did not take the start message")); }
    let t0 = now_ms();
    let mut ctl = 0;
    while ctl == 0 && proc::alive(pid) && now_ms().saturating_sub(t0) < START_WAIT_MS {
        proc::serve_memory_only(pid);
        for l in proc::take_lines(pid) {
            match l.strip_prefix(ipc::LINE_CTL).and_then(|h| h.trim().strip_prefix("0x")) { Some(h) => ctl = u64::from_str_radix(h, 16).unwrap_or(0), None => serial::write_line(&l) }
        }
        if ctl == 0 { proc::doze(); }
    }
    if ctl == 0 { return Err(String::from("it did not answer")); }
    let ok = get32(pid, ctl, offset_of!(ipc::Ctl, magic)) == Some(ipc::MAGIC) && get32(pid, ctl, offset_of!(ipc::Ctl, version)) == Some(ipc::VERSION);
    let facts = get64(pid, ctl, offset_of!(ipc::Ctl, facts_addr)).unwrap_or(0);
    if !ok || proc::user_span(ctl, 0, core::mem::size_of::<ipc::Ctl>() as u64).is_none()
        || proc::user_span(facts, 0, ipc::FACTS_BYTES as u64).is_none() { return Err(String::from("its control block or buffer is not valid")); }
    Ok((ctl, facts))
}

/// Whether the server can be asked now; why not, for people.
pub fn ready() -> Result<(), String> {
    if settings::update_server().is_none() { return Err(String::from("no server for updates is set; `config set update-server https://…` sets one")); }
    let p = PORT.lock();
    if p.pid == 0 { return Err(String::from("the update service (updaterd) is not running")); }
    if p.said.0.is_empty() { return Err(String::from("the network is not up")); }
    Ok(())
}

/// Asks the server now.
pub fn check() -> Result<(), String> {
    ready()?;
    if proc::kernel_send(pid(), &[ipc::MSG_CHECK]) { Ok(()) } else { Err(String::from("the update service (updaterd) is busy; try again in a moment")) }
}

/// What it does, for the shell and Software.
pub fn status() -> aush::updates::Doing {
    let p = PORT.lock();
    aush::updates::Doing { running: p.pid != 0, up: !p.said.0.is_empty(), what: p.doing.clone(), next_min: p.next_ms.saturating_sub(now_ms()).div_ceil(60_000), why: p.why.clone() }
}

/// Notes for the person at the screen since the last call.
pub fn take_notes() -> Vec<aush::updates::Note> { core::mem::take(&mut PORT.lock().notes) }

const READY: &str = "Updates are ready";
/// How many notes wait for somebody to sign in; the oldest go first.
const NOTES_MAX: usize = 8;

/// Text from the daemon as people may see it: printable, and not endless.
fn plain(t: &str) -> String { t.chars().filter(|c| (' '..='~').contains(c)).take(160).collect() }

/// One pass of the main loop: takes over an `updaterd` initd started, reads its lines, keeps what it brings, and tells
/// it what is new here.
pub fn poll(s: &mut crate::Sess) {
    // How the start went with a new system, once there is a screen to say it on.
    static TOLD: AtomicBool = AtomicBool::new(false);
    if crate::FIRST_FRAME_MS.load(Ordering::Relaxed) != 0 && !TOLD.swap(true, Ordering::Relaxed) {
        if let Some(n) = s.system_news() { klog!("[info] updates: {}: {}", n.0, n.1); PORT.lock().notes.push(n); }
    }
    let pending = PENDING.load(Ordering::Relaxed);
    if pending != 0 && pid() == 0 {
        PENDING.store(0, Ordering::Relaxed);
        match handshake(pending) {
            Ok((ctl, facts)) => {
                { let mut p = PORT.lock(); let notes = core::mem::take(&mut p.notes); *p = Port { pid: pending, ctl, facts, notes, ..NONE }; }
                klog!("[ ok ] updates: updaterd (pid {}, uid {}, console/memory/messages/network only) started by initd", pending, UPDATE_UID);
            }
            Err(e) => {
                klog!("[warn] updates: updaterd did not start ({}); nothing is fetched", e);
                if proc::alive(pending) { let _ = proc::end(pending, 0, true); }
            }
        }
    }
    let (pid, ctl, facts, written, seen) = { let p = PORT.lock(); (p.pid, p.ctl, p.facts, p.written, p.offer) };
    if pid == 0 { return; }
    if !proc::alive(pid) {
        let mut p = PORT.lock();
        let notes = core::mem::take(&mut p.notes);
        *p = Port { notes, ..NONE };
        drop(p);
        klog!("[warn] updates: updaterd (pid {}) ended; initd decides whether it starts again", pid);
        return;
    }
    for l in proc::take_lines(pid) {
        if let Some(r) = l.strip_prefix(ipc::LINE_DOING) { PORT.lock().doing = plain(r); }
        else if let Some(r) = l.strip_prefix(ipc::LINE_WAIT) { rests(s, r); }
        else { serial::write_line(&l); }
    }
    let offer = get32(pid, ctl, offset_of!(ipc::Ctl, offer_seq)).unwrap_or(seen);
    if offer != seen { PORT.lock().offer = offer; look(s, pid, ctl, offer); }
    tell(s, pid, ctl, facts, written);
}

/// The daemon rests: `<milliseconds> <why>`. What a person asked for is installed, and they are told what is new.
fn rests(s: &mut crate::Sess, r: &str) {
    let (ms, why) = r.split_once(' ').unwrap_or((r, ""));
    let why = plain(why);
    let (was, came) = {
        let mut p = PORT.lock();
        p.doing.clear();
        p.next_ms = now_ms() + ms.parse::<u64>().unwrap_or(0).min(1 << 40);
        (core::mem::replace(&mut p.why, why.clone()), core::mem::take(&mut p.came))
    };
    // The same trouble again is said once.
    if !why.is_empty() && why != was { klog!("[warn] updates: {}", why); }
    let mut notes = s.finish_asked(&why);
    if came { look_again(); }
    // What is installed by itself is told when it is.
    let auto = settings::auto_update();
    let mut new = if came && auto != Auto::All { s.updates_waiting() } else { Vec::new() };
    if auto == Auto::Programs { new.retain(|n| n.0 == SYSTEM_NAME); }
    if !new.is_empty() {
        let mut t: Vec<String> = new.iter().take(NAMED_MAX).map(|(n, v)| format!("{} {}", n, v)).collect();
        if new.len() > NAMED_MAX { t.push(format!("{} more", new.len() - NAMED_MAX)); }
        klog!("[ ok ] updates: {} can be installed", new.len());
        // Nobody may have been here to see the last one.
        PORT.lock().notes.retain(|n| n.0 != READY);
        notes.push((String::from(READY), format!("{}. Software installs them.", t.join(", ")), false));
    }
    note(notes);
}

fn note(notes: Vec<aush::updates::Note>) {
    let mut p = PORT.lock();
    p.notes.extend(notes);
    let over = p.notes.len().saturating_sub(NOTES_MAX);
    p.notes.drain(..over);
}

/// Installs what came without anybody asking, if an administrator chose so. The caller knows that nobody is at the machine
/// (`passes::unasked`). Answers after how many milliseconds it is worth another look.
pub fn install_unasked(s: &mut crate::Sess) -> u64 {
    const LOOK_MS: u64 = 1_000;
    static BUSY: crate::klock::Mutex<Vec<String>> = crate::klock::Mutex::new(Vec::new());
    if settings::auto_update() == Auto::Off { return LOOK_MS; }
    let anew = UNASKED.swap(false, Ordering::Relaxed);
    let busy = BUSY.lock().clone();
    // The packages are read and checked for this, so not for programs that run still.
    if !anew && busy.iter().all(|n| proc::runs(n)) { return if busy.is_empty() { LOOK_MS } else { BUSY_MS }; }
    let r = s.install_unasked();
    for (l, ok) in &r.lines { klog!("[{}] updates: {}", if *ok { " ok " } else { "warn" }, l); }
    for n in r.busy.iter().filter(|n| !busy.contains(n)) { klog!("[info] updates: {} runs now; it is renewed when it does not", n); }
    // Nobody may have seen that they were ready.
    if !r.notes.is_empty() { PORT.lock().notes.retain(|n| n.0 != READY); }
    *BUSY.lock() = r.busy;
    note(r.notes);
    BUSY_MS
}

/// Looks at the file the daemon fetched, keeps it if it is good, and says so.
fn look(s: &mut crate::Sess, pid: u32, ctl: u64, offer: u32) {
    let mut name = String::new();
    let r = (|| {
        // A compromised daemon may modify or unmap the shared descriptor at any point.
        // Copy every field once, reject incomplete reads, and validate before allocation.
        let unreadable = || String::from("its offer descriptor cannot be read");
        let addr = get64(pid, ctl, offset_of!(ipc::Ctl, offer_addr)).ok_or_else(unreadable)?;
        let len = u64::from(get32(pid, ctl, offset_of!(ipc::Ctl, offer_len)).ok_or_else(unreadable)?);
        let from = get64(pid, ctl, offset_of!(ipc::Ctl, offer_at)).ok_or_else(unreadable)?;
        let total = get64(pid, ctl, offset_of!(ipc::Ctl, offer_total)).ok_or_else(unreadable)?;
        let n = get32(pid, ctl, offset_of!(ipc::Ctl, offer_name_len)).ok_or_else(unreadable)? as usize;
        if !(1..=ipc::NAME_BYTES).contains(&n) { return Err(String::from("its name is invalid")); }
        let mut bytes = [0u8; ipc::NAME_BYTES];
        if !proc::peek_at(pid, ctl, offset_of!(ipc::Ctl, offer_name) as u64, &mut bytes[..n]) { return Err(unreadable()); }
        name = core::str::from_utf8(&bytes[..n]).ok().filter(|n| ipc::valid_offer_name(n)).ok_or("its name is invalid")?.into();
        let system = name.starts_with(SYSTEM_FILE);
        if !ipc::valid_offer_extent(system, from, total, len, FILE_MAX, apppkg::updates::SYSTEM_MAX) { return Err(String::from("its offer length or offset is invalid")); }
        if proc::user_span(addr, 0, len).is_none() { return Err(String::from("its buffer is outside the user address space")); }
        let mut file = Vec::new();
        file.try_reserve_exact(len as usize).map_err(|_| String::from("there is not enough memory to check it"))?;
        file.resize(len as usize, 0);
        if !proc::peek(pid, addr, &mut file) { return Err(String::from("it cannot be read")); }
        if system { s.take_system(&name, from, total, &file) } else { s.take_update(&name, &file).map(Some) }
    })();
    match &r {
        Ok(Some(what)) => { klog!("[ ok ] updates: {}", what); if name.starts_with(SYSTEM_FILE) || name.contains(".aa") { PORT.lock().came = true; } }
        // More of it comes.
        Ok(None) => {}
        Err(e) => klog!("[warn] updates: {} not taken: {}", if name.is_empty() { "a file" } else { &name }, e),
    }
    let why = plain(&r.err().unwrap_or_default());
    let _ = put32(pid, ctl, offset_of!(ipc::Ctl, answer_len), why.len() as u32) && proc::poke_at(pid, ctl, offset_of!(ipc::Ctl, answer) as u64, why.as_bytes());
    core::sync::atomic::fence(Ordering::SeqCst);
    let _ = put32(pid, ctl, offset_of!(ipc::Ctl, answer_seq), offer);
    let _ = proc::kernel_send(pid, &[ipc::MSG_ANSWER]);
}

/// Writes the facts if one of them changed and the daemon has read the last ones.
fn tell(s: &mut crate::Sess, pid: u32, ctl: u64, buf: u64, written: u32) {
    let up = s.host.hw.nic.as_ref().is_some_and(|n| n.ip != [0; 4] || now_ms() >= NO_IPV4_MS);
    let server = settings::update_server().filter(|_| up).unwrap_or_default();
    let uid = s.me.uid;
    let now = (server, uid, s.fs.root.is_unlocked(uid));
    // Somebody else is here, with programs of their own.
    static WHO: AtomicU64 = AtomicU64::new(0);
    let who = u64::from(uid) << 1 | u64::from(now.2);
    if WHO.swap(who, Ordering::Relaxed) != who { look_again(); }
    {
        let changed = s.updates_changed();
        let mut p = PORT.lock();
        p.stale |= changed || p.said != now;
        // Nobody is asked: what is here is nobody's business.
        if !p.stale || (now.0.is_empty() && p.said.0.is_empty() && p.written != 0) { return; }
    }
    if get32(pid, ctl, offset_of!(ipc::Ctl, taken_seq)) != Some(written) { return; }
    let (mut text, mut certs) = (String::from("server \n"), Vec::new());
    if !now.0.is_empty() {
        text = s.update_facts().text();
        for c in s.certificate_authorities().iter().flat_map(|f| netproto::x509::trusted(f)) {
            // (Without a list of withdrawn certificates more would count than should: then nothing does.)
            if text.len() + certs.len() + 4 + c.len() > ipc::FACTS_BYTES {
                klog!("[warn] updates: the trust store is larger than updaterd can take; no server with https is trusted");
                certs.clear();
                break;
            }
            certs.extend_from_slice(&(c.len() as u32).to_le_bytes());
            certs.extend_from_slice(&c);
        }
    }
    if text.len() > ipc::FACTS_BYTES { return; }
    let next = written.wrapping_add(1).max(1);
    let ok = proc::poke(pid, buf, text.as_bytes()) && (certs.is_empty() || proc::poke_at(pid, buf, text.len() as u64, &certs))
        && put32(pid, ctl, offset_of!(ipc::Ctl, facts_len), text.len() as u32) && put32(pid, ctl, offset_of!(ipc::Ctl, certs_len), certs.len() as u32);
    core::sync::atomic::fence(Ordering::SeqCst);
    if !ok || !put32(pid, ctl, offset_of!(ipc::Ctl, facts_seq), next) { return; }
    let _ = proc::kernel_send(pid, &[ipc::MSG_FACTS]);
    let mut p = PORT.lock();
    // The network went or came: what was wrong before says nothing now.
    if p.said.0 != now.0 { p.why.clear(); p.doing.clear(); p.next_ms = 0; }
    p.written = next;
    p.said = now;
    p.stale = false;
}
