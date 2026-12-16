//! The network: the kernel's side of it.
//!
//! The TCP/IP stack (smoltcp 0.12: ARP, IPv4, the DHCP client, ICMP, UDP, DNS, TCP) and the small HTTP/1.0
//! server that publishes `/public` read-only run outside the kernel, in `netd` (see `abi/netipc.rs` and
//! `userland/src/bin/netd.rs`): a process under the network account with a system-call filter that leaves it
//! the console, memory and messages. Nothing the kernel runs parses a TCP, UDP, DHCP, DNS or HTTP message.
//!
//! The kernel keeps the adapter (through its ring-3 driver), the firewall, which judges every received frame
//! before it is copied to `netd`, and the files the HTTP server publishes. `Net` keeps the interface the shell
//! commands use: its calls become requests to `netd`, and the desktop loop's `poll` moves frames, log lines
//! and file reads. If `netd` ends, `poll` starts it again (a few times) and it asks for a new DHCP lease.
use super::nic::UserNic;
use crate::proc;
use crate::proc::sysabi;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::mem::offset_of;
use core::sync::atomic::Ordering;

#[path = "../../../abi/netipc.rs"]
pub mod ipc;
use ipc::Ctl;

fn ticks() -> u64 { crate::arch::idt::TICKS.load(Ordering::Relaxed) }
fn now_ms() -> u64 { ticks() * 10 }

// ---------------------------------------------------------------- firewall
// The firewall (rules, policies, connection tracking) is `netproto::filter`, tested on the host. Received frames
// are judged before they are copied to `netd`, and frames `netd` sends before they reach the adapter.
pub use netproto::filter::{name, parse_policy, parse_rule, rule_words, Firewall, Proto};

/// Where the rules are kept.
pub const FW_FILE: &str = "/System/Library/firewall.conf";

// ---------------------------------------------------------------- netd
/// The network account: owns no files.
pub const NET_UID: u32 = 903;
/// Pages `netd` may map: its heap and stack, the frame rings, the request, answer and file buffers.
const MAP_LIMIT_PAGES: u64 = 8192;
const START_WAIT_MS: u64 = 3_000;
/// Restarts after `netd` ends unexpectedly, at least a second apart.
const RESTARTS: u32 = 5;

/// Answer from a DNS lookup.
pub struct Dns { pub addrs: Vec<[u8; 4]>, pub ms: u64, /// Seconds left in the cache, when the answer came from it.
    pub cached: Option<u64> }


/// The HTTP server as the shell sees it.
pub struct Server { pub port: u16, pub hits: u64, pub log: Vec<String> }
/// What the file callback returns for a request path: status, content type, body.
pub type Reply = (u16, &'static str, Vec<u8>);

pub struct Net {
    pub nic: UserNic,
    pub ip: [u8; 4], pub prefix: u8, pub router: [u8; 4], pub dns_server: [u8; 4], pub server: [u8; 4],
    pub lease: Option<u32>,
    pub events: Vec<String>,
    pub serve: Option<Server>,
    pub firewall: Firewall,
    /// Frames from `netd` the kernel refused (bad length).
    pub tx_bad: u64,
    /// Requests answered by `netd`, and their total and worst round trip (microseconds).
    pub asked: u64, pub ask_us: u64, pub ask_max_us: u64,
    pid: u32,
    ctl: u64,
    rx_wr: u32, tx_rd: u32, log_rd: u32, fetch_ack: u32, req_seq: u32,
    restarts: u32,
    ended_at: u64,
    /// Program connections (`CALL_NET_*`): (netd's id, the owning pid).
    socks: Vec<(u32, u32)>,
    /// Listening program sockets: (id, protocol, port), each a service the firewall lets connections reach.
    listens: Vec<(u32, Proto, u16)>,
    /// Connections opened by programs since boot, and refused by the filter or permissions.
    pub socks_opened: u64,
}

fn image() -> Option<&'static [u8]> { crate::PROGRAMS.iter().find(|(n, _)| *n == "netd").map(|(_, i)| *i) }

/// Waits (letting interrupts and other CPUs run) until `done` or `ms` pass, serving `pid`'s memory requests
/// meanwhile (the desktop loop that normally does is waiting here).
fn wait_until(pid: u32, ms: u64, mut done: impl FnMut() -> bool) -> bool {
    let t0 = now_ms();
    loop {
        proc::serve_memory_only(pid);
        if done() { return true; }
        if now_ms().saturating_sub(t0) > ms { return false; }
        proc::doze();
    }
}

impl Net {
    pub fn new(nic: UserNic) -> Net {
        let mut n = Net { nic, ip: [0; 4], prefix: 0, router: [0; 4], dns_server: [0; 4], server: [0; 4], lease: None, events: Vec::new(), serve: None,
            firewall: Firewall::default(), tx_bad: 0, asked: 0, ask_us: 0, ask_max_us: 0, pid: 0, ctl: 0, rx_wr: 0, tx_rd: 0, log_rd: 0, fetch_ack: 0, req_seq: 0, restarts: 0, ended_at: 0, socks: Vec::new(), listens: Vec::new(), socks_opened: 0 };
        if let Err(e) = n.start() { n.events.push(format!("net: the network service did not start: {}", e)); }
        n
    }

    /// The `netd` process, if it runs.
    pub fn service(&self) -> Option<u32> { (self.pid != 0).then_some(self.pid) }

    /// Starts `netd` and waits until it names its control block.
    fn start(&mut self) -> Result<(), String> {
        let image = image().ok_or_else(|| String::from("netd is not installed"))?;
        let pid = proc::spawn_held("netd", image, NET_UID, "net")?;
        proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC, None);
        proc::set_map_limit(pid, MAP_LIMIT_PAGES);
        proc::mark_service(pid);
        proc::release(pid);
        let mut msg = vec![ipc::MSG_START];
        msg.extend_from_slice(&self.nic.mac);
        msg.extend_from_slice(&aurora_crypto::rng::u64().to_le_bytes());
        if !proc::kernel_send(pid, &msg) { let _ = proc::end(pid, 0, true); return Err(String::from("it did not take the start message")); }
        let mut ctl = 0;
        let mut other = Vec::new();
        wait_until(pid, START_WAIT_MS, || {
            for l in proc::take_lines(pid) {
                match l.strip_prefix("netd: ctl 0x") { Some(h) => ctl = u64::from_str_radix(h.trim(), 16).unwrap_or(0), None => other.push(l) }
            }
            ctl != 0 || !proc::alive(pid)
        });
        self.events.extend(other);
        let ok = ctl != 0 && read_ctl(pid, ctl).is_some();
        if !ok { if proc::alive(pid) { let _ = proc::end(pid, 0, true); } return Err(String::from("it did not answer")); }
        self.pid = pid; self.ctl = ctl;
        self.rx_wr = 0; self.tx_rd = 0; self.log_rd = 0; self.fetch_ack = 0; self.req_seq = 0;
        self.ip = [0; 4];
        crate::serial::write_line(&format!("[ ok ] net: TCP/IP stack in netd (pid {}, uid {}, console/memory/messages only); the kernel keeps the adapter and the firewall", pid, NET_UID));
        Ok(())
    }

    fn put(&self, off: usize, bytes: &[u8]) -> bool { proc::poke(self.pid, self.ctl + off as u64, bytes) }
    fn wake(&self) { proc::kernel_send(self.pid, &[ipc::MSG_WAKE]); }

    /// `netd` ended or broke the protocol: forget it; `poll` starts another.
    fn lost(&mut self, why: &str) {
        if self.pid == 0 { return; }
        for l in proc::take_lines(self.pid) { self.events.push(l); }
        if proc::alive(self.pid) { let _ = proc::end(self.pid, 0, true); }
        self.events.push(format!("net: the network service {}", why));
        // Its connections went with it.
        self.socks.clear();
        for (_, p, port) in core::mem::take(&mut self.listens) { self.firewall.listen(p, port, false); }
        self.pid = 0;
        self.ip = [0; 4];
        self.ended_at = now_ms();
    }

    /// Moves frames between the adapter and `netd`, takes its log lines and its configuration.
    pub fn poll(&mut self) {
        if self.pid != 0 && !proc::alive(self.pid) { self.lost("ended"); }
        if self.pid == 0 {
            // Frames that arrive meanwhile go nowhere.
            while self.nic.recv().is_some() {}
            if self.restarts >= RESTARTS || now_ms().saturating_sub(self.ended_at) < 1000 || image().is_none() { return; }
            self.restarts += 1;
            let port = self.serve.as_ref().map(|s| s.port);
            match self.start() {
                Ok(()) => {
                    self.events.push(format!("net: network service started again (pid {}, restart {} of {})", self.pid, self.restarts, RESTARTS));
                    if let Some(p) = port { if let Err(e) = self.start_server(p) { self.events.push(format!("net: the HTTP server did not come back: {}", e)); } }
                }
                Err(e) => { self.events.push(format!("net: the network service did not start again: {}", e)); self.ended_at = now_ms(); }
            }
            return;
        }
        for l in proc::take_lines(self.pid) { self.events.push(l); }
        let Some(c) = read_ctl(self.pid, self.ctl) else { self.lost("broke its control block"); return };
        // Wire to netd: every frame the firewall admits, while the ring has room.
        let mut woke = false;
        while self.rx_wr.wrapping_sub(c.rx_rd) < ipc::SLOTS as u32 {
            let Some(f) = self.nic.recv() else { break };
            if f.len() < 14 || f.len() > ipc::FRAME_MAX || !self.firewall.admit(&f, now_ms()) { continue; }
            let mut slot = Vec::with_capacity(8 + f.len());
            slot.extend_from_slice(&(f.len() as u32).to_le_bytes());
            slot.extend_from_slice(&[0; 4]);
            slot.extend_from_slice(&f);
            if !proc::poke(self.pid, c.rx_addr + ((self.rx_wr as usize % ipc::SLOTS) * ipc::SLOT_BYTES) as u64, &slot) { self.lost("unmapped its receive ring"); return; }
            self.rx_wr = self.rx_wr.wrapping_add(1);
            woke = true;
        }
        if self.rx_wr.wrapping_sub(c.rx_rd) > ipc::SLOTS as u32 { self.lost("broke its receive ring"); return; }
        // With the ring full, frames wait in the adapter's mailbox.
        if woke { self.put(offset_of!(Ctl, rx_wr), &self.rx_wr.to_le_bytes()); }
        // netd to wire.
        let pending = c.tx_wr.wrapping_sub(self.tx_rd);
        if pending > ipc::SLOTS as u32 { self.lost("broke its transmit ring"); return; }
        for _ in 0..pending {
            let at = c.tx_addr + ((self.tx_rd as usize % ipc::SLOTS) * ipc::SLOT_BYTES) as u64;
            let mut len = [0u8; 4];
            if !proc::peek(self.pid, at, &mut len) { self.lost("unmapped its transmit ring"); return; }
            let len = u32::from_le_bytes(len) as usize;
            if (14..=ipc::FRAME_MAX).contains(&len) {
                let mut f = vec![0u8; len];
                if !proc::peek(self.pid, at + 8, &mut f) { self.tx_bad += 1; }
                else if self.firewall.release(&f, now_ms()) { self.nic.send(&f); }
            } else { self.tx_bad += 1; }
            self.tx_rd = self.tx_rd.wrapping_add(1);
        }
        if pending > 0 { self.put(offset_of!(Ctl, tx_rd), &self.tx_rd.to_le_bytes()); }
        // Log lines: lease changes and HTTP requests.
        let lines = c.log_wr.wrapping_sub(self.log_rd);
        if lines > ipc::LOG_SLOTS as u32 { self.lost("broke its log ring"); return; }
        for _ in 0..lines {
            let mut slot = [0u8; ipc::LOG_BYTES];
            if !proc::peek(self.pid, c.log_addr + ((self.log_rd as usize % ipc::LOG_SLOTS) * ipc::LOG_BYTES) as u64, &mut slot) { self.lost("unmapped its log"); return; }
            let end = slot[1..].iter().position(|&b| b == 0).map_or(ipc::LOG_BYTES, |p| p + 1);
            // Printable text only: a line from netd may quote what a visitor sent.
            let text: String = String::from_utf8_lossy(&slot[1..end]).chars().filter(|ch| !ch.is_control()).collect();
            match (slot[0], self.serve.as_mut()) {
                (ipc::LOG_HTTP, Some(s)) => s.log.push(text),
                _ => self.events.push(text),
            }
            self.log_rd = self.log_rd.wrapping_add(1);
        }
        if lines > 0 { self.put(offset_of!(Ctl, log_rd), &self.log_rd.to_le_bytes()); }
        self.ip = c.ip;
        if c.ip != [0; 4] {
            self.prefix = c.prefix.min(32) as u8;
            self.router = c.router; self.dns_server = c.dns; self.server = c.server;
            self.lease = (c.lease != ipc::NO_LEASE).then_some(c.lease);
        }
        if let Some(s) = self.serve.as_mut() { s.hits = c.serve_hits; }
        if woke || lines > 0 || pending > 0 { self.wake(); }
    }

    /// Hands `netd` the files its HTTP server asked for. `fetch` maps a request path to a reply.
    pub fn serve_step(&mut self, fetch: &mut dyn FnMut(&str) -> Reply) {
        if self.pid == 0 { return; }
        let Some(c) = read_ctl(self.pid, self.ctl) else { return };
        if c.fetch_seq == self.fetch_ack { return; }
        let n = (c.fetch_len as usize).min(ipc::PATH_MAX);
        let path = String::from_utf8_lossy(&c.fetch_path[..n]).into_owned();
        let (status, ctype, body) = fetch(&path);
        let (status, ctype, body) = if body.len() > ipc::FETCH_MAX { (413, "text/plain; charset=utf-8", b"file too large to serve\n".to_vec()) } else { (status, ctype, body) };
        if !body.is_empty() && !proc::poke(self.pid, c.fetch_addr, &body) { self.lost("unmapped its file buffer"); return; }
        let mut ct = [0u8; ipc::CTYPE_MAX];
        let k = ctype.len().min(ipc::CTYPE_MAX - 1);
        ct[..k].copy_from_slice(&ctype.as_bytes()[..k]);
        self.put(offset_of!(Ctl, fetch_ctype), &ct);
        self.put(offset_of!(Ctl, fetch_status), &(status as u32).to_le_bytes());
        self.put(offset_of!(Ctl, fetch_body), &(body.len() as u32).to_le_bytes());
        core::sync::atomic::fence(Ordering::SeqCst);
        self.fetch_ack = c.fetch_seq;
        self.put(offset_of!(Ctl, fetch_ack), &self.fetch_ack.to_le_bytes());
        self.wake();
    }

    /// One request to `netd`: waits up to `ms` (plus a margin) for the answer, moving frames meanwhile.
    fn ask(&mut self, op: u32, args: [u64; 3], payload: &[u8], ms: u64) -> Result<([u64; 3], Vec<u8>), String> {
        if self.pid == 0 { return Err(String::from("the network service is not running")); }
        if payload.len() > ipc::REQ_MAX { return Err(String::from("too much data for one request")); }
        let Some(c) = read_ctl(self.pid, self.ctl) else { self.lost("broke its control block"); return Err(String::from("the network service stopped")) };
        if !payload.is_empty() && !proc::poke(self.pid, c.req_addr, payload) { self.lost("unmapped its request buffer"); return Err(String::from("the network service stopped")); }
        self.put(offset_of!(Ctl, req_op), &op.to_le_bytes());
        self.put(offset_of!(Ctl, req_len), &(payload.len() as u32).to_le_bytes());
        for (i, f) in [offset_of!(Ctl, req_a), offset_of!(Ctl, req_b), offset_of!(Ctl, req_c)].iter().enumerate() { self.put(*f, &args[i].to_le_bytes()); }
        core::sync::atomic::fence(Ordering::SeqCst);
        self.req_seq = c.req_seq.wrapping_add(1);
        self.put(offset_of!(Ctl, req_seq), &self.req_seq.to_le_bytes());
        self.wake();
        let (pid, seq) = (self.pid, self.req_seq);
        let t0 = unsafe { core::arch::x86_64::_rdtsc() };
        let mut answer = None;
        wait_until(pid, ms + 3000, || {
            self.poll();
            if self.pid != pid { return true; }
            answer = read_ctl(pid, self.ctl).filter(|c| c.resp_seq == seq);
            answer.is_some()
        });
        let Some(a) = answer else {
            if self.pid == pid { self.lost("did not answer a request"); }
            return Err(String::from("the network service did not answer"));
        };
        // Only requests netd answers from what it holds (no network round trip) measure the path to it.
        if matches!(op, ipc::OP_DNS_LIST | ipc::OP_DNS_FLUSH | ipc::OP_SERVE | ipc::OP_UNSERVE) {
            let us = proc::tsc_us(unsafe { core::arch::x86_64::_rdtsc() }.saturating_sub(t0));
            self.asked += 1; self.ask_us += us; self.ask_max_us = self.ask_max_us.max(us);
        }
        let len = (a.resp_len as usize).min(ipc::RESP_MAX);
        let mut data = vec![0u8; len];
        if len > 0 && !proc::peek(pid, a.resp_addr, &mut data) { self.lost("unmapped its answer buffer"); return Err(String::from("the network service stopped")); }
        if a.resp_status != ipc::ST_OK {
            let t: String = String::from_utf8_lossy(&data[..len.min(200)]).chars().filter(|ch| !ch.is_control()).collect();
            return Err(t);
        }
        Ok(([a.resp_a, a.resp_b, a.resp_c], data))
    }

    /// Opens a connection for process `pid` (`CALL_NET_OPEN`); permissions were checked by the caller.
    pub fn sock_open(&mut self, pid: u32, udp: bool, host: &str, port: u16) -> Result<u32, (sysabi::Errno, String)> {
        use sysabi::Errno;
        self.sock_reap();
        if self.socks.iter().filter(|s| s.1 == pid).count() >= sysabi::NET_OPEN_MAX || self.socks.len() >= sysabi::NET_SOCKS_MAX {
            return Err((Errno::Again, String::from("too many connections open")));
        }
        if port == 0 { return Err((Errno::Inval, String::from("bad port"))); }
        let addr = match parse_ip(host) {
            Some(a) => a,
            None => {
                if host.is_empty() || host.len() > 253 || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') { return Err((Errno::Inval, String::from("bad host name"))); }
                let d = self.resolve(host).map_err(|e| (Errno::NoEnt, e))?;
                *d.addrs.first().ok_or((Errno::NoEnt, format!("{}: no address", host)))?
            }
        };
        let proto = if udp { ipc::SOCK_UDP } else { ipc::SOCK_TCP };
        let (v, _) = self.ask(ipc::OP_SOCK_OPEN, [proto, ipc::addr_arg(addr), port as u64], &[], 1000).map_err(|e| (Errno::Pipe, e))?;
        let id = v[0] as u32;
        self.socks.push((id, pid));
        self.socks_opened += 1;
        Ok(id)
    }

    /// A listening socket for process `pid` on `port` of every address (`CALL_NET_OPEN` with host `*`). Ports
    /// below 1024 are the admin's.
    pub fn sock_listen(&mut self, pid: u32, udp: bool, port: u16, admin: bool) -> Result<u32, (sysabi::Errno, String)> {
        use sysabi::Errno;
        self.sock_reap();
        if self.socks.iter().filter(|s| s.1 == pid).count() >= sysabi::NET_OPEN_MAX || self.socks.len() >= sysabi::NET_SOCKS_MAX {
            return Err((Errno::Again, String::from("too many connections open")));
        }
        if port == 0 { return Err((Errno::Inval, String::from("bad port"))); }
        if port < 1024 && !admin { return Err((Errno::Acces, String::from("ports below 1024 are the admin's"))); }
        let proto = if udp { Proto::Udp } else { Proto::Tcp };
        if self.listens.iter().any(|l| (l.1, l.2) == (proto, port)) || (!udp && self.serve.as_ref().is_some_and(|s| s.port == port)) {
            return Err((Errno::Exist, String::from("the port is in use")));
        }
        let kind = if udp { ipc::SOCK_UDP } else { ipc::SOCK_TCP };
        let (v, _) = self.ask(ipc::OP_SOCK_LISTEN, [kind, 0, port as u64], &[], 1000).map_err(|e| (if e.contains("in use") { Errno::Exist } else { Errno::Pipe }, e))?;
        let id = v[0] as u32;
        if !self.firewall.listen(proto, port, true) {
            let _ = self.ask(ipc::OP_SOCK_CLOSE, [id as u64, 0, 0], &[], 1000);
            return Err((Errno::Again, String::from("too many listening services")));
        }
        self.socks.push((id, pid));
        self.listens.push((id, proto, port));
        self.socks_opened += 1;
        Ok(id)
    }

    fn unlisten(&mut self, id: u32) {
        if let Some(i) = self.listens.iter().position(|l| l.0 == id) {
            let (_, p, port) = self.listens.remove(i);
            self.firewall.listen(p, port, false);
        }
    }

    fn owned(&self, pid: u32, id: u32) -> Result<(), (sysabi::Errno, String)> {
        if self.socks.iter().any(|s| *s == (id, pid)) { Ok(()) } else { Err((sysabi::Errno::BadF, String::from("no such connection"))) }
    }

    pub fn sock_send(&mut self, pid: u32, id: u32, data: &[u8]) -> Result<usize, (sysabi::Errno, String)> {
        self.owned(pid, id)?;
        let data = &data[..data.len().min(sysabi::NET_CHUNK_MAX)];
        self.ask(ipc::OP_SOCK_SEND, [id as u64, 0, 0], data, 1000).map(|(v, _)| v[0] as usize)
            .map_err(|e| (if e.contains("listening") || e.contains("no datagram") { sysabi::Errno::Inval } else { sysabi::Errno::Pipe }, e))
    }

    /// (state word, bytes, extra) for `CALL_NET_RECV`. `extra` is the sender for a UDP listener, and for a TCP
    /// listener that took a connection, the new connection's id and peer.
    pub fn sock_recv(&mut self, pid: u32, id: u32, max: usize) -> Result<(&'static str, Vec<u8>, Option<String>), (sysabi::Errno, String)> {
        self.owned(pid, id)?;
        let room = self.socks.iter().filter(|s| s.1 == pid).count() < sysabi::NET_OPEN_MAX && self.socks.len() < sysabi::NET_SOCKS_MAX;
        let (v, d) = self.ask(ipc::OP_SOCK_RECV, [id as u64, max.min(sysabi::NET_CHUNK_MAX) as u64, room as u64], &[], 1000).map_err(|e| (sysabi::Errno::Pipe, e))?;
        let peer = |x: u64| { let (a, p) = ipc::arg_peer(x); format!("{}:{}", super::nic::ip_str(&a), p) };
        match v[0] {
            ipc::SOCK_ST_LISTENING => return Ok(("listening", d, None)),
            ipc::SOCK_ST_ACCEPTED => {
                let nid = v[1] as u32;
                self.socks.push((nid, pid));
                self.socks_opened += 1;
                let who = peer(v[2]);
                crate::serial::write_line(&format!("[ ok ] net: pid {} accepted a connection from {} (connection {} on {})", pid, who, nid, id));
                return Ok(("accepted", d, Some(format!("{} {}", nid, who))));
            }
            _ => {}
        }
        let st = match v[0] { ipc::SOCK_ST_OPENING => "opening", ipc::SOCK_ST_OPEN => "open", ipc::SOCK_ST_EOF => "eof", _ => "closed" };
        let from = (self.listens.iter().any(|l| l.0 == id) && v[2] != 0).then(|| peer(v[2]));
        Ok((st, d, from))
    }

    pub fn sock_close(&mut self, pid: u32, id: u32) -> Result<(), (sysabi::Errno, String)> {
        self.owned(pid, id)?;
        self.socks.retain(|s| *s != (id, pid));
        self.unlisten(id);
        let _ = self.ask(ipc::OP_SOCK_CLOSE, [id as u64, 0, 0], &[], 1000);
        Ok(())
    }

    /// Closes the connections of processes that ended.
    pub fn sock_reap(&mut self) {
        let dead: Vec<(u32, u32)> = self.socks.iter().filter(|s| !proc::alive(s.1)).copied().collect();
        for (id, pid) in dead {
            crate::serial::write_line(&format!("[ ok ] net: closed connection {} of ended process {}", id, pid));
            self.socks.retain(|s| s.0 != id);
            self.unlisten(id);
            let _ = self.ask(ipc::OP_SOCK_CLOSE, [id as u64, 0, 0], &[], 1000);
        }
    }

    /// Open program connections: (id, pid).
    pub fn socks(&self) -> &[(u32, u32)] { &self.socks }

    /// Waits for the first DHCP lease.
    pub fn dhcp(&mut self, ms: u64) -> bool {
        let pid = self.pid;
        if pid == 0 { return false; }
        wait_until(pid, ms, || { self.poll(); self.ip != [0; 4] || self.pid != pid })
            && self.ip != [0; 4]
    }

    /// Cached names: (name, addresses, seconds left), and the hit and miss counts.
    pub fn dns_cache(&mut self) -> (Vec<(String, Vec<[u8; 4]>, u64)>, u64, u64) {
        let Ok((v, d)) = self.ask(ipc::OP_DNS_LIST, [0; 3], &[], 100) else { return (Vec::new(), 0, 0) };
        let list = String::from_utf8_lossy(&d).lines().filter_map(|l| {
            let mut f = l.split('\t');
            let name: String = f.next()?.chars().filter(|ch| !ch.is_control()).take(253).collect();
            let addrs = f.next()?.split(',').filter_map(parse_ip).collect();
            Some((name, addrs, f.next()?.parse().ok()?))
        }).collect();
        (list, v[0], v[1])
    }

    pub fn dns_flush(&mut self) { let _ = self.ask(ipc::OP_DNS_FLUSH, [0; 3], &[], 100); }

    pub fn resolve(&mut self, name: &str) -> Result<Dns, String> {
        if let Some(ip) = parse_ip(name) { return Ok(Dns { addrs: vec![ip], ms: 0, cached: None }); }
        let (v, d) = self.ask(ipc::OP_RESOLVE, [0; 3], name.as_bytes(), 5000)?;
        let addrs: Vec<[u8; 4]> = d.chunks_exact(4).map(|a| [a[0], a[1], a[2], a[3]]).collect();
        if addrs.is_empty() { return Err(format!("{}: no IPv4 address", name)); }
        Ok(Dns { addrs, ms: v[0], cached: v[1].checked_sub(1) })
    }

    /// Sends one datagram and waits up to `ms` for a reply from `dst:dport`.
    pub fn udp_ask(&mut self, dst: [u8; 4], dport: u16, data: &[u8], ms: u64) -> Result<Vec<u8>, String> {
        self.ask(ipc::OP_UDP, [ipc::addr_arg(dst), dport as u64, ms], data, ms).map(|(_, d)| d)
    }

    /// Opens a TCP connection, sends `req`, and reads until the peer closes. Returns (data, handshake ms, total ms).
    pub fn tcp_exchange(&mut self, dst: [u8; 4], dport: u16, req: &[u8], ms: u64) -> Result<(Vec<u8>, u64, u64), String> {
        // Connecting, then reading: each may take up to `ms`.
        self.ask(ipc::OP_TCP, [ipc::addr_arg(dst), dport as u64, ms], req, 2 * ms).map(|(v, d)| (d, v[0], v[1]))
    }

    /// One ICMP echo; returns the round-trip time in ms.
/// One request about the WireGuard tunnel (`ipc::VPN_*`): netd's first value and its text.
    pub fn vpn(&mut self, op: u64, addr: [u8; 4], payload: &[u8]) -> Result<(u64, String), String> {
        self.ask(ipc::OP_VPN, [op, ipc::addr_arg(addr), 3000], payload, 3000).map(|(v, d)| (v[0], String::from_utf8_lossy(&d).chars().filter(|c| *c == '\n' || !c.is_control()).collect()))
    }

    pub fn ping(&mut self, dst: [u8; 4], seq: u16) -> Option<u64> {
        self.ask(ipc::OP_PING, [ipc::addr_arg(dst), seq as u64, 1000], &[], 1000).ok().map(|(v, _)| v[0])
    }

    pub fn start_server(&mut self, port: u16) -> Result<(), String> {
        self.ask(ipc::OP_SERVE, [0, port as u64, 0], &[], 100)?;
        if let Some(old) = self.serve.take() { self.firewall.listen(Proto::Tcp, old.port, false); }
        self.firewall.listen(Proto::Tcp, port, true);
        self.serve = Some(Server { port, hits: 0, log: Vec::new() });
        Ok(())
    }

    pub fn stop_server(&mut self) {
        let _ = self.ask(ipc::OP_UNSERVE, [0; 3], &[], 100);
        if let Some(old) = self.serve.take() { self.firewall.listen(Proto::Tcp, old.port, false); }
    }
}

impl Drop for Net {
    fn drop(&mut self) { if self.pid != 0 && proc::alive(self.pid) { let _ = proc::end(self.pid, 0, true); } }
}

fn read_ctl(pid: u32, at: u64) -> Option<Ctl> {
    let mut raw = [0u8; core::mem::size_of::<Ctl>()];
    if !proc::peek(pid, at, &mut raw) { return None; }
    // Every bit pattern is a valid Ctl: it holds only integers and byte arrays.
    let c: Ctl = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const Ctl) };
    (c.magic == ipc::MAGIC && c.version == ipc::VERSION).then_some(c)
}

pub fn parse_ip(s: &str) -> Option<[u8; 4]> {
    let p: Vec<u8> = s.split('.').filter_map(|x| x.parse().ok()).collect();
    if p.len() == 4 && s.split('.').count() == 4 { Some([p[0], p[1], p[2], p[3]]) } else { None }
}
