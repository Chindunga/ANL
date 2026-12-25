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
/// eth0's configuration when the admin set one: `static a.b.c.d/len [router a.b.c.d] [dns a.b.c.d]`.
pub const NET_FILE: &str = "/System/Library/network.conf";
/// What a remembered Wi-Fi network is joined with.
#[derive(Clone, PartialEq, Eq)]
pub enum WifiKey {
    Open,
    /// WPA2-Personal: the PMK netd derived.
    Pmk([u8; 32]),
    /// WPA3-Personal: the passphrase (SAE gives a fresh PMK each time).
    Pass(Vec<u8>),
}

impl Drop for WifiKey {
    fn drop(&mut self) { match self { WifiKey::Pmk(k) => k.fill(0), WifiKey::Pass(w) => w.iter_mut().for_each(|b| *b = 0), WifiKey::Open => {} } }
}

impl WifiKey {
    pub fn name(&self) -> &'static str { match self { WifiKey::Open => "open", WifiKey::Pmk(_) => "WPA2-Personal", WifiKey::Pass(_) => "WPA3-Personal" } }
}

/// The VPN configuration brought up at every start (`net vpn auto on`), empty for none: a copy of the admin's file,
/// whose own is sealed until the admin signs in. A system file only the kernel reads, like `WIFI_FILE`.
pub const VPN_FILE: &str = "/etc/aura/vpn";
/// Text with keys in it: zeroed when it goes.
pub struct Secret(Vec<u8>);
impl Drop for Secret { fn drop(&mut self) { self.0.iter_mut().for_each(|b| *b = 0); core::hint::black_box(&self.0); } }

/// Remembered Wi-Fi networks: one line each, the SSID in hex, a space, then the PMK in hex (WPA2), "sae:" and the
/// passphrase in hex (WPA3, where SAE needs it each time), or "open". A system file that only the kernel reads, in
/// the private sphere; a WPA2 passphrase is never stored.
pub const WIFI_FILE: &str = "/etc/aura/wifi";

/// A static IPv4 configuration for eth0, in place of DHCP.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct StaticV4 { pub ip: [u8; 4], pub prefix: u8, pub router: [u8; 4], pub dns: [u8; 4] }

impl StaticV4 {
    /// Reads `a.b.c.d/len [router a.b.c.d] [dns a.b.c.d]` (the words after `static`).
    pub fn parse(words: &[&str]) -> Result<StaticV4, &'static str> {
        let (first, rest) = words.split_first().ok_or("an address is needed: a.b.c.d/len")?;
        let (a, l) = first.split_once('/').ok_or("give the prefix length: a.b.c.d/len")?;
        let ip = parse_ip(a).filter(|ip| ip[0] != 0 && ip[0] != 127 && ip[0] < 224).ok_or("not a usable IPv4 address")?;
        let prefix = l.parse::<u8>().ok().filter(|l| (1..=30).contains(l)).ok_or("the prefix length must be 1 to 30")?;
        let mut s = StaticV4 { ip, prefix, router: [0; 4], dns: [0; 4] };
        let mut it = rest.iter();
        while let Some(k) = it.next() {
            let v = it.next().and_then(|v| parse_ip(v)).filter(|v| *v != [0; 4]).ok_or("router and dns take an IPv4 address")?;
            match *k { "router" | "gateway" => s.router = v, "dns" => s.dns = v, _ => return Err("only router and dns may follow the address") }
        }
        let mask = u32::MAX << (32 - prefix as u32);
        if s.router != [0; 4] && u32::from_be_bytes(s.router) & mask != u32::from_be_bytes(ip) & mask { return Err("the router must be on the address's own network"); }
        if s.router == ip { return Err("the router cannot be this machine's own address"); }
        Ok(s)
    }
    pub fn text(&self) -> String {
        let mut t = format!("static {}/{}", super::nic::ip_str(&self.ip), self.prefix);
        if self.router != [0; 4] { t.push_str(&format!(" router {}", super::nic::ip_str(&self.router))); }
        if self.dns != [0; 4] { t.push_str(&format!(" dns {}", super::nic::ip_str(&self.dns))); }
        t
    }
    /// The saved file's configuration: its first `static` line, or None (DHCP).
    pub fn load(text: &str) -> Option<StaticV4> {
        text.lines().find_map(|l| l.trim().strip_prefix("static ").and_then(|w| StaticV4::parse(&w.split_whitespace().collect::<Vec<_>>()).ok()))
    }
}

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
/// AAAA records, like [`Dns`].
pub struct Dns6 { pub addrs: Vec<[u8; 16]>, pub ms: u64, pub cached: Option<u64> }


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
    /// Sends on programs' connections: how many, and the time netd took to take the bytes (total and longest, us).
    pub sends: u64, pub send_us: u64, pub send_max_us: u64,
    /// The same for `OP_SOCK_RECV`, and the bytes received.
    pub recvs: u64, pub recv_us: u64, pub recv_max_us: u64, pub recv_bytes: u64,
    pid: u32,
    ctl: u64,
    rx_wr: u32, tx_rd: u32, log_rd: u32, fetch_ack: u32, req_seq: u32,
    restarts: u32,
    ended_at: u64,
    /// Program connections (`CALL_NET_*`): (netd's id, the owning pid).
    socks: Vec<(u32, u32)>,
    /// Listening program sockets: (id, protocol, port), each a service the firewall lets connections reach.
    listens: Vec<(u32, Proto, u16)>,
    /// Test builds: frames queued as if received (`net junk`), and whether each skips the firewall.
    injected: alloc::collections::VecDeque<(Vec<u8>, bool)>,
    injected_total: u64,
    /// Frames from netd's radio link, judged by the firewall, on their way back (`ipc::SLOT_*`).
    /// Frames went to `netd` since a held wait last asked it: one of them may be what a program waits for.
    pub arrived: bool,
    judged: alloc::collections::VecDeque<(Vec<u8>, u8)>,
    /// Connections opened by programs since boot, and refused by the filter or permissions.
    pub socks_opened: u64,
    /// The admin's static address (None: DHCP); `net_dirty` when it changed and must be saved to `NET_FILE`.
    pub static_v4: Option<StaticV4>,
    pub net_dirty: bool,
    /// Remembered Wi-Fi networks (SSID, PMK; None for an open one), told to netd at each start; `wifi_dirty` when
    /// the list changed and must be saved to `WIFI_FILE`.
    pub wifi_known: Vec<(Vec<u8>, WifiKey)>,
    /// A join was asked for since boot: the radio may be in use even with nothing remembered.
    wifi_used: bool,
    /// A Wi-Fi action went through here (join, leave, scan, forget): the desktop may have set its bar icon from it,
    /// so the next state check tells the desktop even if the state looks unchanged.
    pub wifi_bar_stale: bool,
    pub wifi_dirty: bool,
    /// The name others on the network may find this computer by (`set_name`), and the one they do find it by, with
    /// `.local` (netd says it: another machine may have had the first).
    name: Option<String>,
    pub found_as: String,
    /// The VPN's configuration while the tunnel is up, given to each new netd before anything else, so that what goes
    /// through the tunnel never goes past it because netd was started again. `vpn_auto`: brought up at every start,
    /// from `VPN_FILE`; `vpn_dirty` when that file must be written (or emptied).
    vpn_conf: Option<Secret>,
    pub vpn_auto: bool,
    pub vpn_dirty: bool,
    /// The UDP port the configuration listens on (`ListenPort`), open in the firewall while the tunnel is up.
    vpn_port: Option<u16>,
    /// Test builds (`net impair`): the share of frames, in percent, dropped each way between the adapter and
    /// netd (evenly: at 10%, every tenth frame), how many were dropped and how many were seen (received, sent).
    pub impair: u8,
    pub impaired: [u64; 2],
    pub impair_seen: [u64; 2],
}

fn image() -> Option<&'static [u8]> { crate::PROGRAMS.iter().find(|(n, _)| *n == "netd").map(|(_, i)| *i) }

/// Creates `netd` held, under its own account (`net`) and sandbox, with its limits. Nothing of it runs yet.
fn prepare() -> Result<u32, String> {
    let image = image().ok_or_else(|| String::from("netd is not installed"))?;
    let pid = proc::spawn_held("netd", image, NET_UID, "net")?;
    proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC, None);
    proc::set_map_limit(pid, MAP_LIMIT_PAGES);
    proc::mark_service(pid);
    Ok(pid)
}

/// A `netd` initd started that has not been handed an adapter yet (0: none), and the one serving now.
static PENDING: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static RUNNING: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// initd starts `netd` (its `netd` unit): the kernel creates it held, under its own account and sandbox. It
/// waits for its start message until there is an adapter; the main loop hands it the adapter and its control
/// block. A `netd` that is already running (initd started again after a failure) is the one the new initd
/// gets: there is only ever one. Runs in the kernel task's spawn job; initd (checked by `proc`) is its parent.
pub fn spawn_for_init() -> Result<u32, String> {
    use core::sync::atomic::Ordering::Relaxed;
    let running = RUNNING.load(Relaxed);
    if running != 0 && proc::alive(running) {
        crate::serial::write_line(&format!("[ ok ] net: initd took over the running netd (pid {})", running));
        return Ok(running);
    }
    let pending = PENDING.load(Relaxed);
    if pending != 0 && proc::alive(pending) { return Ok(pending); }
    let pid = prepare()?;
    PENDING.store(pid, Relaxed);
    Ok(pid)
}

/// The `netd` serving the network, if any (for `services`).
pub fn netd_pid() -> u32 { let p = RUNNING.load(core::sync::atomic::Ordering::Relaxed); if p != 0 && proc::alive(p) { p } else { 0 } }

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

/// netd's IPv6 state in words (`ipc::OP_V6`), each empty without.
pub struct V6 {
    pub link: String,
    /// The address made from the router's prefix, and that router.
    pub address: String, pub router: String,
    /// The address new connections come from.
    pub temporary: String,
    pub resolvers: String,
    /// The resolver, of either family, that answered last.
    pub answered: String,
    /// The DHCPv6 server's address, with its prefix length.
    pub dhcp: String,
}

impl Net {
    pub fn new(nic: UserNic) -> Net {
        let mut n = Net { nic, ip: [0; 4], prefix: 0, router: [0; 4], dns_server: [0; 4], server: [0; 4], lease: None, events: Vec::new(), serve: None,
            firewall: Firewall::default(), tx_bad: 0, asked: 0, ask_us: 0, ask_max_us: 0, sends: 0, send_us: 0, send_max_us: 0, recvs: 0, recv_us: 0, recv_max_us: 0, recv_bytes: 0, pid: 0, ctl: 0, rx_wr: 0, tx_rd: 0, log_rd: 0, fetch_ack: 0, req_seq: 0, restarts: 0, ended_at: 0, socks: Vec::new(), listens: Vec::new(), injected: alloc::collections::VecDeque::new(), injected_total: 0, judged: alloc::collections::VecDeque::new(), arrived: false, socks_opened: 0, static_v4: None, net_dirty: false, wifi_known: Vec::new(), wifi_dirty: false, name: None, found_as: String::new(), vpn_conf: None, vpn_auto: false, vpn_dirty: false, vpn_port: None, wifi_used: false, wifi_bar_stale: false, impair: 0, impaired: [0; 2], impair_seen: [0; 2] };
        if let Err(e) = n.start() {
            // Where initd runs, its netd may not have been started yet: `poll` takes it over when it is.
            if proc::init_managed() { n.events.push(String::from("net: the adapter waits for netd, which initd starts")); }
            else { n.events.push(format!("net: the network service did not start: {}", e)); }
        }
        n
    }

    /// The `netd` process, if it runs.
    pub fn service(&self) -> Option<u32> { (self.pid != 0).then_some(self.pid) }

    /// Starts `netd` and waits until it names its control block. Where initd runs, it takes the `netd` initd
    /// started instead; until there is one the network waits (`poll` takes it over when it comes).
    fn start(&mut self) -> Result<(), String> {
        let pid = if proc::init_managed() {
            let p = PENDING.swap(0, core::sync::atomic::Ordering::Relaxed);
            if p == 0 || !proc::alive(p) { return Err(String::from("waiting for initd to start netd")); }
            p
        } else {
            let p = prepare()?;
            proc::release(p);
            p
        };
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
        RUNNING.store(pid, core::sync::atomic::Ordering::Relaxed);
        self.rx_wr = 0; self.tx_rd = 0; self.log_rd = 0; self.fetch_ack = 0; self.req_seq = 0;
        self.judged.clear();
        self.ip = [0; 4];
        crate::serial::write_line(&format!("[ ok ] net: TCP/IP stack in netd (pid {}, uid {}, console/memory/messages only{}); the kernel keeps the adapter and the firewall", pid, NET_UID, if proc::init_managed() { ", started by initd" } else { "" }));
        Ok(())
    }

    /// Whether `net impair` drops this frame (`dir` 0 received, 1 sent): spread evenly, so a test sees the
    /// same losses on every run.
    fn lose(&mut self, dir: usize) -> bool {
        if self.impair == 0 { return false; }
        let k = self.impair_seen[dir];
        self.impair_seen[dir] += 1;
        (k + 1) * self.impair as u64 / 100 > k * self.impair as u64 / 100
    }

    fn put(&self, off: usize, bytes: &[u8]) -> bool { proc::poke(self.pid, self.ctl.wrapping_add(off as u64), bytes) }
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
        self.vpn_listen(None);
        self.found_as.clear();
        self.pid = 0;
        RUNNING.store(0, core::sync::atomic::Ordering::Relaxed);
        self.ip = [0; 4];
        self.ended_at = now_ms();
    }

    /// Brings back what the kernel keeps for `netd` across its restarts: the VPN (first, so that nothing goes past it),
    /// the computer's name, the Wi-Fi networks, the HTTP server and the static address.
    fn replay(&mut self, port: Option<u16>) {
        if let Some(c) = self.vpn_conf.take() {
            let dirty = self.vpn_dirty;
            if let Err(e) = self.vpn_up(&c.0) { self.events.push(format!("net: the VPN did not come back: {}", e)); }
            // Kept even so: the next netd is asked again.
            self.vpn_conf.get_or_insert(c);
            self.vpn_dirty = dirty;
        }
        if self.name.is_some() { self.name_tell(); }
        if !self.wifi_known.is_empty() { if let Err(e) = self.wifi_tell() { self.events.push(format!("net: the remembered Wi-Fi networks did not reach netd: {}", e)); } }
        if let Some(p) = port { if let Err(e) = self.start_server(p) { self.events.push(format!("net: the HTTP server did not come back: {}", e)); } }
        if let Some(s) = self.static_v4 { if let Err(e) = self.ifconfig(Some(s)) { self.events.push(format!("net: the static address did not come back: {}", e)); } }
    }

    /// Moves frames between the adapter and `netd`, takes its log lines and its configuration.
    pub fn poll(&mut self) {
        if self.pid != 0 && !proc::alive(self.pid) { self.lost("ended"); }
        if self.pid == 0 {
            // Frames that arrive meanwhile go nowhere.
            while self.nic.recv().is_some() {}
            if proc::init_managed() {
                // initd restarts netd by its unit's policy; a new one is taken over here.
                if PENDING.load(core::sync::atomic::Ordering::Relaxed) == 0 { return; }
                let port = self.serve.as_ref().map(|s| s.port);
                match self.start() {
                    Ok(()) => { self.events.push(format!("net: netd (pid {}) started by initd took over the adapter", self.pid)); self.replay(port); }
                    // Ended by the failed start: initd sees it end and applies its policy.
                    Err(e) => self.events.push(format!("net: the network service from initd did not start: {}", e)),
                }
                return;
            }
            if self.restarts >= RESTARTS || now_ms().saturating_sub(self.ended_at) < 1000 || image().is_none() { return; }
            self.restarts += 1;
            let port = self.serve.as_ref().map(|s| s.port);
            match self.start() {
                Ok(()) => {
                    self.events.push(format!("net: network service started again (pid {}, restart {} of {})", self.pid, self.restarts, RESTARTS));
                    self.replay(port);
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
            let (f, raw, flag) = match (self.judged.pop_front(), self.injected.pop_front()) {
                (Some((f, flag)), x) => { if let Some(x) = x { self.injected.push_front(x); } (f, true, flag) }
                (None, Some((f, raw))) => {
                    if self.injected.is_empty() { self.events.push(format!("net: {} injected frame(s) delivered", self.injected_total)); }
                    (f, raw, ipc::SLOT_WIRE)
                }
                (None, None) => match self.nic.recv() { Some(f) => (f, false, ipc::SLOT_WIRE), None => break },
            };
            if f.len() < 14 || f.len() > ipc::FRAME_MAX || (!raw && !self.firewall.admit(&f, now_ms())) { continue; }
            if flag == ipc::SLOT_WIRE && self.lose(0) { self.impaired[0] += 1; continue; }
            let mut slot = Vec::with_capacity(8 + f.len());
            slot.extend_from_slice(&(f.len() as u32).to_le_bytes());
            slot.extend_from_slice(&[flag, 0, 0, 0]);
            slot.extend_from_slice(&f);
            if !proc::poke(self.pid, c.rx_addr.wrapping_add(((self.rx_wr as usize % ipc::SLOTS) * ipc::SLOT_BYTES) as u64), &slot) { self.lost("unmapped its receive ring"); return; }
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
            let at = c.tx_addr.wrapping_add(((self.tx_rd as usize % ipc::SLOTS) * ipc::SLOT_BYTES) as u64);
            let mut head = [0u8; 5];
            if !proc::peek(self.pid, at, &mut head) { self.lost("unmapped its transmit ring"); return; }
            let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
            if (14..=ipc::FRAME_MAX).contains(&len) {
                let mut f = vec![0u8; len];
                if !proc::peek(self.pid, at + 8, &mut f) { self.tx_bad += 1; }
                else {
                    match head[4] {
                        // From netd's radio link or the VPN tunnel, decrypted: judged as if it came off the wire,
                        // and given back.
                        k @ (ipc::SLOT_JUDGE_IN | ipc::SLOT_TUN_IN) => if self.firewall.admit(&f, now_ms()) && self.judged.len() < ipc::JUDGED_MAX {
                            self.judged.push_back((f, if k == ipc::SLOT_JUDGE_IN { ipc::SLOT_ADMITTED } else { ipc::SLOT_TUN_ADMITTED }));
                        },
                        // To either, before encryption: judged as if it were going out on the wire.
                        k @ (ipc::SLOT_JUDGE_OUT | ipc::SLOT_TUN_OUT) => if self.firewall.release(&f, now_ms()) && self.judged.len() < ipc::JUDGED_MAX {
                            self.judged.push_back((f, if k == ipc::SLOT_JUDGE_OUT { ipc::SLOT_RELEASED } else { ipc::SLOT_TUN_RELEASED }));
                        },
                        ipc::SLOT_WIRE => if self.firewall.release(&f, now_ms()) { if self.lose(1) { self.impaired[1] += 1; } else { self.nic.send(&f); } },
                        _ => self.tx_bad += 1,
                    }
                }
            } else { self.tx_bad += 1; }
            self.tx_rd = self.tx_rd.wrapping_add(1);
        }
        if pending > 0 { self.put(offset_of!(Ctl, tx_rd), &self.tx_rd.to_le_bytes()); }
        // Frames just judged go back at once rather than at the next pass.
        let mut back = false;
        while !self.judged.is_empty() && self.rx_wr.wrapping_sub(c.rx_rd) < ipc::SLOTS as u32 {
            let (f, flag) = self.judged.pop_front().unwrap();
            let mut slot = Vec::with_capacity(8 + f.len());
            slot.extend_from_slice(&(f.len() as u32).to_le_bytes());
            slot.extend_from_slice(&[flag, 0, 0, 0]);
            slot.extend_from_slice(&f);
            if !proc::poke(self.pid, c.rx_addr.wrapping_add(((self.rx_wr as usize % ipc::SLOTS) * ipc::SLOT_BYTES) as u64), &slot) { self.lost("unmapped its receive ring"); return; }
            self.rx_wr = self.rx_wr.wrapping_add(1);
            back = true;
        }
        if back { self.put(offset_of!(Ctl, rx_wr), &self.rx_wr.to_le_bytes()); woke = true; }
        // Log lines: lease changes and HTTP requests.
        let lines = c.log_wr.wrapping_sub(self.log_rd);
        if lines > ipc::LOG_SLOTS as u32 { self.lost("broke its log ring"); return; }
        for _ in 0..lines {
            let mut slot = [0u8; ipc::LOG_BYTES];
            if !proc::peek(self.pid, c.log_addr.wrapping_add(((self.log_rd as usize % ipc::LOG_SLOTS) * ipc::LOG_BYTES) as u64), &mut slot) { self.lost("unmapped its log"); return; }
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
        let name = &c.name[..c.name.iter().position(|b| *b == 0).unwrap_or(0)];
        if name != self.found_as.as_bytes() && name.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.')) { self.found_as = String::from_utf8_lossy(name).into_owned(); }
        self.arrived |= woke;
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
        let t0 = crate::arch::cpu::rdtsc();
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
        // Only requests netd answers from what it holds (no network round trip, no new memory) measure the path
        // to it. Starting the HTTP server maps six socket buffers, which takes tens of milliseconds and would hide
        // the doorbell's effect in an average over a few requests.
        if matches!(op, ipc::OP_DNS_LIST | ipc::OP_DNS_FLUSH) {
            let us = proc::tsc_us(crate::arch::cpu::rdtsc().saturating_sub(t0));
            self.asked += 1; self.ask_us += us; self.ask_max_us = self.ask_max_us.max(us);
        }
        if op == ipc::OP_SOCK_SEND {
            let us = proc::tsc_us(crate::arch::cpu::rdtsc().saturating_sub(t0));
            self.sends += 1; self.send_us += us; self.send_max_us = self.send_max_us.max(us);
        }
        if op == ipc::OP_SOCK_RECV {
            let us = proc::tsc_us(crate::arch::cpu::rdtsc().saturating_sub(t0));
            self.recvs += 1; self.recv_us += us; self.recv_max_us = self.recv_max_us.max(us); self.recv_bytes += a.resp_len as u64;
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
    /// Returns the id and the far end in words. A host is an IPv4 address, an IPv6 address (brackets allowed) or
    /// a name: its A records first, then its AAAA records once this machine has an IPv6 address.
    pub fn sock_open(&mut self, pid: u32, udp: bool, host: &str, port: u16) -> Result<(u32, String), (sysabi::Errno, String)> {
        use sysabi::Errno;
        self.sock_reap();
        if self.socks.iter().filter(|s| s.1 == pid).count() >= sysabi::NET_OPEN_MAX || self.socks.len() >= sysabi::NET_SOCKS_MAX {
            return Err((Errno::Again, String::from("too many connections open")));
        }
        if port == 0 { return Err((Errno::Inval, String::from("bad port"))); }
        let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
        let addr: netproto::filter::Addr = match (parse_ip(bare), netproto::ndp::parse_ip6(bare)) {
            (Some(a), _) => netproto::filter::v4(a),
            (None, Some(a)) => {
                // No unspecified, loopback or multicast address; IPv4 goes as IPv4.
                if a[..15] == [0; 15] || a[0] == 0xff { return Err((Errno::Inval, String::from("bad address"))); }
                a
            }
            (None, None) => {
                if host.is_empty() || host.len() > 253 || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') { return Err((Errno::Inval, String::from("bad host name"))); }
                match self.resolve(host) {
                    Ok(d) => netproto::filter::v4(*d.addrs.first().ok_or((Errno::NoEnt, format!("{}: no address", host)))?),
                    Err(e4) => match self.resolve6(host) {
                        Ok(d) => *d.addrs.first().ok_or((Errno::NoEnt, format!("{}: no address", host)))?,
                        Err(_) => return Err((Errno::NoEnt, e4)),
                    },
                }
            }
        };
        let proto = if udp { ipc::SOCK_UDP } else { ipc::SOCK_TCP };
        let (b, payload): (u64, &[u8]) = match netproto::filter::as_v4(&addr) { Some(a) => (ipc::addr_arg(a), &[]), None => (0, &addr) };
        let (v, _) = self.ask(ipc::OP_SOCK_OPEN, [proto, b, port as u64], payload, 1000)
            .map_err(|e| (if e.contains("bad address") || e.contains("no IPv6 address") { Errno::Inval } else { Errno::Pipe }, e))?;
        let id = v[0] as u32;
        self.socks.push((id, pid));
        self.socks_opened += 1;
        Ok((id, netproto::filter::endpoint_str(&addr, port)))
    }

    /// Multicast DNS questions for process `pid` (`ipc::SOCK_MDNS`); the caller checked that it may ask.
    pub fn sock_mdns(&mut self, pid: u32) -> Result<u32, (sysabi::Errno, String)> {
        use sysabi::Errno;
        self.sock_reap();
        if self.socks.iter().filter(|s| s.1 == pid).count() >= sysabi::NET_OPEN_MAX || self.socks.len() >= sysabi::NET_SOCKS_MAX {
            return Err((Errno::Again, String::from("too many connections open")));
        }
        let (v, _) = self.ask(ipc::OP_SOCK_OPEN, [ipc::SOCK_MDNS, 0, 0], &[], 1000).map_err(|e| (Errno::Pipe, e))?;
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

    /// Test builds: queues `count` malformed frames addressed to this machine as if the adapter had received
    /// them (`raw`: past the firewall, straight to netd's stack). Most get valid checksums after the damage, so
    /// the parsers go past the first check. Returns how many were queued.
    #[cfg(feature = "test-serial")]
    pub fn junk(&mut self, count: usize, raw: bool, seed: u64) -> usize {
        let count = count.min(20_000 - self.injected.len().min(20_000));
        let mut x = seed | 1;
        let mut rnd = move || { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x };
        let (mac, me, peer) = (self.nic.mac, self.ip, self.router);
        let port = self.serve.as_ref().map_or(80, |s| s.port);
        for _ in 0..count {
            let r = rnd();
            let mut f = junk_template((r % 9) as u8, mac, me, peer, port, &mut rnd);
            // Damage: flipped bytes, a cut, and length or header-size fields set at random.
            for _ in 0..(rnd() % 6) { let i = 14 + (rnd() as usize % (f.len() - 14)); f[i] = rnd() as u8; }
            if rnd() % 5 == 0 { let ip = 14; if f.len() > ip + 4 { let v = rnd() as u16; f[ip + 2..ip + 4].copy_from_slice(&v.to_be_bytes()); } }
            if rnd() % 7 == 0 && f.len() > 14 { f[14] = (f[14] & 0xF0) | (rnd() as u8 & 0x0F); }
            if rnd() % 4 == 0 { if rnd() % 3 != 0 { junk_checksums(&mut f); } let cut = 14 + rnd() as usize % (f.len() - 13); f.truncate(cut.max(15)); }
            else if rnd() % 5 != 0 { junk_checksums(&mut f); }
            self.injected.push_back((f, raw));
        }
        self.injected_total += count as u64;
        count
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
        let (v, mut d) = self.ask(ipc::OP_SOCK_RECV, [id as u64, max.min(sysabi::NET_CHUNK_MAX) as u64, room as u64], &[], 1000).map_err(|e| (sysabi::Errno::Pipe, e))?;
        // An IPv6 peer's address leads the payload.
        let six = if v[2] & ipc::PEER_V6 != 0 && d.len() >= 16 { let mut a = [0u8; 16]; a.copy_from_slice(&d[..16]); d.drain(..16); Some(a) } else { None };
        let peer = |x: u64| match six {
            Some(a) => netproto::filter::endpoint_str(&a, x as u16),
            None => { let (a, p) = ipc::arg_peer(x); format!("{}:{}", super::nic::ip_str(&a), p) }
        };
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

    /// `CALL_NET_SET`: `option` is one of `ipc::SET_*`.
    pub fn sock_set(&mut self, pid: u32, id: u32, option: u64, value: u64) -> Result<(), (sysabi::Errno, String)> {
        self.owned(pid, id)?;
        self.ask(ipc::OP_SOCK_SET, [id as u64, option, value], &[], 1000).map(|_| ()).map_err(|e| (if e.contains("not a TCP") { sysabi::Errno::Inval } else { sysabi::Errno::Pipe }, e))
    }

    pub fn sock_close(&mut self, pid: u32, id: u32) -> Result<(), (sysabi::Errno, String)> {
        self.owned(pid, id)?;
        self.socks.retain(|s| *s != (id, pid));
        self.unlisten(id);
        let _ = self.ask(ipc::OP_SOCK_CLOSE, [id as u64, 0, 0], &[], 1000);
        Ok(())
    }

    /// `ipc::READY_*` for each of `pid`'s connections `ids` (`READY_GONE` for one it does not own).
    pub fn sock_poll(&mut self, pid: u32, ids: &[u32]) -> Result<Vec<u8>, String> {
        let mine: Vec<u32> = ids.iter().copied().filter(|id| self.socks.iter().any(|s| *s == (*id, pid))).collect();
        let ready = if mine.is_empty() { Vec::new() } else {
            let payload: Vec<u8> = mine.iter().flat_map(|id| id.to_le_bytes()).collect();
            self.ask(ipc::OP_SOCK_POLL, [0; 3], &payload, 500)?.1
        };
        Ok(ids.iter().map(|id| mine.iter().position(|m| m == id).and_then(|k| ready.get(k).copied()).unwrap_or(ipc::READY_GONE)).collect())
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
    /// The cache: (name, record type, addresses, seconds left).
    pub fn dns_cache(&mut self) -> (Vec<(String, &'static str, Vec<String>, u64)>, u64, u64) {
        let Ok((v, d)) = self.ask(ipc::OP_DNS_LIST, [0; 3], &[], 100) else { return (Vec::new(), 0, 0) };
        let list = String::from_utf8_lossy(&d).lines().filter_map(|l| {
            let mut f = l.split('\t');
            let name: String = f.next()?.chars().filter(|ch| !ch.is_control()).take(253).collect();
            // Addresses are re-read, so only addresses are shown.
            let addrs = f.next()?.split(',').filter_map(|a| parse_ip(a).map(|x| super::nic::ip_str(&x)).or_else(|| netproto::ndp::parse_ip6(a).map(|x| netproto::filter::addr_str(&x)))).collect();
            let left = f.next()?.parse().ok()?;
            Some((name, if f.next() == Some("AAAA") { "AAAA" } else { "A" }, addrs, left))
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

    /// AAAA records of `name`.
    pub fn resolve6(&mut self, name: &str) -> Result<Dns6, String> {
        if let Some(ip) = netproto::ndp::parse_ip6(name) { return Ok(Dns6 { addrs: vec![ip], ms: 0, cached: None }); }
        let (v, d) = self.ask(ipc::OP_RESOLVE, [1, 0, 0], name.as_bytes(), 5000)?;
        let addrs: Vec<[u8; 16]> = d.chunks_exact(16).map(|a| { let mut x = [0u8; 16]; x.copy_from_slice(a); x }).collect();
        if addrs.is_empty() { return Err(format!("{}: no IPv6 address", name)); }
        Ok(Dns6 { addrs, ms: v[0], cached: v[1].checked_sub(1) })
    }

    /// Names the resolver netd asks (`None`: those DHCP named again). Returns netd's line about it.
    pub fn dns_server(&mut self, server: Option<(netproto::filter::Addr, u16)>) -> Result<String, String> {
        let four = server.and_then(|s| netproto::filter::as_v4(&s.0));
        let six = server.map(|s| s.0).filter(|_| four.is_none());
        let (_, d) = self.ask(ipc::OP_DNS_SERVER, [four.map_or(0, ipc::addr_arg), server.map_or(0, |s| s.1 as u64), 0], six.as_ref().map_or(&[], |a| &a[..]), 500)?;
        Ok(String::from_utf8_lossy(&d).chars().filter(|c| !c.is_control()).collect())
    }

    /// Sets a static IPv4 address (or DHCP again with None) in netd, and remembers it to save and re-apply.
    pub fn ifconfig(&mut self, cfg: Option<StaticV4>) -> Result<String, String> {
        let args = cfg.map_or([0; 3], |s| [ipc::addr_arg(s.ip) | (s.prefix as u64) << 32, ipc::addr_arg(s.router), ipc::addr_arg(s.dns)]);
        let (_, d) = self.ask(ipc::OP_IFCONFIG, args, &[], 500)?;
        if self.static_v4 != cfg { self.static_v4 = cfg; self.net_dirty = true; }
        Ok(String::from_utf8_lossy(&d).chars().filter(|c| !c.is_control()).collect())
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
    fn vpn(&mut self, op: u64, addr: [u8; 4], payload: &[u8]) -> Result<(u64, String), String> {
        self.ask(ipc::OP_VPN, [op, ipc::addr_arg(addr), 3000], payload, 3000).map(|(v, d)| (v[0], String::from_utf8_lossy(&d).chars().filter(|c| *c == '\n' || !c.is_control()).collect()))
    }

    /// The firewall lets datagrams to the tunnel's own port in while a configuration names one.
    fn vpn_listen(&mut self, port: Option<u16>) {
        if let Some(p) = core::mem::replace(&mut self.vpn_port, port) { self.firewall.listen(Proto::Udp, p, false); }
        if let Some(p) = port { if !self.firewall.listen(Proto::Udp, p, true) { self.events.push(String::from("net: too many listening services: the VPN's port is not open")); } }
    }

    /// Brings the tunnel up with the configuration `conf`, which is kept for the next netd.
    pub fn vpn_up(&mut self, conf: &[u8]) -> Result<String, String> {
        let (port, text) = self.vpn(ipc::VPN_UP, [0; 4], conf)?;
        self.vpn_listen(u16::try_from(port).ok().filter(|p| *p != 0));
        self.vpn_dirty |= self.vpn_auto && self.vpn_conf.as_ref().is_none_or(|c| c.0 != conf);
        self.vpn_conf = Some(Secret(conf.to_vec()));
        Ok(text)
    }

    /// Ends the tunnel; false if there was none. With `net vpn auto on` it comes back at the next start.
    pub fn vpn_down(&mut self) -> Result<bool, String> {
        self.vpn_listen(None);
        self.vpn_conf = None;
        self.vpn(ipc::VPN_DOWN, [0; 4], &[]).map(|(v, _)| v == 1)
    }

    pub fn vpn_status(&mut self) -> Result<String, String> { self.vpn(ipc::VPN_STATUS, [0; 4], &[]).map(|(_, t)| t) }

    /// An ICMP echo through the tunnel: milliseconds.
    pub fn vpn_ping(&mut self, to: &netproto::filter::Addr) -> Result<u64, String> {
        match netproto::filter::as_v4(to) { Some(a) => self.vpn(ipc::VPN_PING, a, &[]), None => self.vpn(ipc::VPN_PING, [0; 4], to) }.map(|(ms, _)| ms)
    }

    /// Whether the tunnel in use now comes up at every start.
    pub fn vpn_auto(&mut self, on: bool) -> Result<(), &'static str> {
        if on && self.vpn_conf.is_none() { return Err("the VPN is down: bring it up first (net vpn up)"); }
        self.vpn_auto = on;
        self.vpn_dirty = true;
        Ok(())
    }

    /// The saved configuration (`VPN_FILE`), at the start: true if there is one. A netd that is there gets it now.
    pub fn vpn_load(&mut self, text: Vec<u8>) -> bool {
        if text.is_empty() { return false; }
        self.vpn_auto = true;
        let c = Secret(text);
        if self.pid != 0 { if let Err(e) = self.vpn_up(&c.0) { self.events.push(format!("net: the saved VPN did not come up: {}", e)); } }
        self.vpn_conf.get_or_insert(c);
        self.vpn_dirty = false;
        true
    }
    /// What `VPN_FILE` should hold (nothing without `auto`); None: what it holds already, the tunnel being down.
    pub fn vpn_save(&self) -> Option<&[u8]> { if !self.vpn_auto { Some(&[]) } else { self.vpn_conf.as_ref().map(|c| &c.0[..]) } }

    /// One request about Wi-Fi (`ipc::WIFI_*`): netd's first value and its text. A join scans first when it must and
    /// waits for the handshake, so it may take a few seconds.
    pub fn wifi(&mut self, op: u64, payload: &[u8]) -> Result<(u64, String), String> {
        if op != ipc::WIFI_STATUS { self.wifi_bar_stale = true; }
        self.ask(ipc::OP_WIFI, [op, 0, 0], payload, 9000).map(|(v, d)| (v[0], String::from_utf8_lossy(&d).chars().filter(|c| *c == '\n' || *c == '\t' || !c.is_control()).collect()))
    }

    /// The Wi-Fi state for the bar: 0 not connected, 1 to 3 bars while connected. Asks netd only when the radio can
    /// be in use (something remembered, or a join since boot); netd answers the status from what it holds.
    pub fn wifi_bars(&mut self) -> u8 {
        if self.pid == 0 || (!self.wifi_used && self.wifi_known.is_empty()) { return 0; }
        let Ok((v, d)) = self.ask(ipc::OP_WIFI, [ipc::WIFI_STATUS, 0, 0], &[], 300) else { return 0 };
        if v[0] != 1 { return 0; }
        let t = String::from_utf8_lossy(&d);
        let dbm = t.find(" dBm").and_then(|e| t[..e].rsplit(' ').next()).and_then(|n| n.parse::<i32>().ok()).unwrap_or(-90);
        match dbm { s if s >= -55 => 3, s if s >= -70 => 2, _ => 1 }
    }

    /// The name others on the network may find this computer by, None for none: netd tells it, and the firewall lets their
    /// questions in. Kept for the next netd.
    pub fn set_name(&mut self, name: Option<String>) {
        if name == self.name { return; }
        if name.is_some() != self.name.is_some() && !self.firewall.listen(Proto::Udp, ipc::MDNS_PORT, name.is_some()) {
            self.events.push(String::from("net: too many listening services: others cannot ask for this computer's name"));
        }
        self.name = name;
        if self.pid != 0 { self.name_tell(); }
    }

    fn name_tell(&mut self) {
        let n = self.name.clone().unwrap_or_default();
        if let Err(e) = self.ask(ipc::OP_NAME, [!n.is_empty() as u64, 0, 0], n.as_bytes(), 1000) { self.events.push(format!("net: the network service did not take the computer's name: {}", e)); }
    }

    /// Tells netd the remembered networks; it joins the strongest one in range by itself.
    pub fn wifi_tell(&mut self) -> Result<u64, String> {
        let mut p = Vec::new();
        for (ssid, key) in &self.wifi_known {
            p.push(ssid.len() as u8);
            p.extend_from_slice(ssid);
            match key {
                WifiKey::Open => p.push(0),
                WifiKey::Pmk(k) => { p.push(1); p.extend_from_slice(k); }
                WifiKey::Pass(w) => { p.push(2); p.push(w.len() as u8); p.extend_from_slice(w); }
            }
        }
        let r = self.ask(ipc::OP_WIFI, [ipc::WIFI_KNOWN, 0, 0], &p, 3000).map(|(v, _)| v[0]);
        p.iter_mut().for_each(|b| *b = 0);
        r
    }

    /// Joins a network; once joined it is remembered: a WPA2 network with the PMK netd derived (never the
    /// passphrase), a WPA3 network with its passphrase (SAE makes a fresh PMK each time, so nothing else joins it).
    pub fn wifi_join(&mut self, ssid: &[u8], pass: &[u8]) -> Result<String, String> {
        self.wifi_used = true;
        self.wifi_bar_stale = true;
        let mut p = Vec::from(ssid);
        p.push(0);
        // No passphrase given for a remembered network: its PMK (WPA2) or its passphrase (WPA3) goes instead.
        let mut sent: Vec<u8> = Vec::from(pass);
        match self.wifi_known.iter().find(|(s, _)| s == ssid) {
            Some((_, WifiKey::Pmk(k))) if pass.is_empty() => { p.push(1); p.extend_from_slice(k); }
            Some((_, WifiKey::Pass(w))) if pass.is_empty() => { p.extend_from_slice(w); sent = w.clone(); }
            _ => p.extend_from_slice(pass),
        }
        let r = self.ask(ipc::OP_WIFI, [ipc::WIFI_JOIN, 0, 0], &p, 9000);
        p.iter_mut().for_each(|b| *b = 0);
        let (v, mut d) = match r { Ok(x) => x, Err(e) => { sent.iter_mut().for_each(|b| *b = 0); return Err(e); } };
        // netd says what to remember: 32 and the PMK (WPA2), 1 for the passphrase sent (WPA3), 0 for nothing (open).
        let (key, skip) = match v[1] {
            32 if d.len() >= 32 => { let k: [u8; 32] = d[..32].try_into().unwrap(); d[..32].fill(0); (WifiKey::Pmk(k), 32) }
            1 => (WifiKey::Pass(core::mem::take(&mut sent)), 0),
            _ => (WifiKey::Open, 0),
        };
        sent.iter_mut().for_each(|b| *b = 0);
        let text = String::from_utf8_lossy(&d[skip..]).chars().filter(|c| *c == '\n' || !c.is_control()).collect();
        let entry = (Vec::from(ssid), key);
        if !self.wifi_known.contains(&entry) {
            self.wifi_known.retain(|(s, _)| s != ssid);
            self.wifi_known.insert(0, entry);
            self.wifi_known.truncate(ipc::WIFI_KNOWN_MAX);
            self.wifi_dirty = true;
            let _ = self.wifi_tell();
        }
        Ok(text)
    }

    /// Forgets a remembered network (netd leaves it if it is the one in use). False if it was not remembered.
    pub fn wifi_forget(&mut self, ssid: &[u8]) -> Result<bool, String> {
        self.wifi_bar_stale = true;
        let before = self.wifi_known.len();
        self.wifi_known.retain(|(s, _)| s != ssid);
        if self.wifi_known.len() == before { return Ok(false); }
        self.wifi_dirty = true;
        self.wifi_tell().map(|_| true)
    }

    pub fn wifi_load(&mut self, text: &str) -> usize {
        let hex = |h: &str| -> Option<Vec<u8>> { (h.len() % 2 == 0).then(|| (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).ok()).collect::<Option<Vec<u8>>>()).flatten() };
        self.wifi_known.clear();
        for l in text.lines() {
            let mut f = l.split_whitespace();
            let (Some(ssid), Some(k)) = (f.next().and_then(hex), f.next()) else { continue };
            let key = if k == "open" { WifiKey::Open }
                else if let Some(w) = k.strip_prefix("sae:") { match hex(w).filter(|w| (8..=63).contains(&w.len())) { Some(w) => WifiKey::Pass(w), None => continue } }
                else { match hex(k).and_then(|v| <[u8; 32]>::try_from(v).ok()) { Some(p) => WifiKey::Pmk(p), None => continue } };
            if !ssid.is_empty() && ssid.len() <= 32 && self.wifi_known.len() < ipc::WIFI_KNOWN_MAX { self.wifi_known.push((ssid, key)); }
        }
        self.wifi_known.len()
    }

    pub fn wifi_save(&self) -> String {
        let hex = |b: &[u8]| b.iter().map(|x| format!("{:02x}", x)).collect::<String>();
        self.wifi_known.iter().map(|(s, k)| format!("{} {}\n", hex(s), match k { WifiKey::Open => String::from("open"), WifiKey::Pmk(p) => hex(p), WifiKey::Pass(w) => format!("sae:{}", hex(w)) })).collect()
    }

    pub fn ping(&mut self, dst: [u8; 4], seq: u16) -> Option<u64> {
        self.ask(ipc::OP_PING, [ipc::addr_arg(dst), seq as u64, 1000], &[], 1000).ok().map(|(v, _)| v[0])
    }

    /// Pings an IPv6 address; milliseconds, or why not.
    pub fn ping6(&mut self, dst: [u8; 16], seq: u16) -> Result<u64, String> {
        self.ask(ipc::OP_PING6, [0, seq as u64, 1000], &dst, 1500).map(|(v, _)| v[0])
    }

    pub fn v6(&mut self) -> Option<V6> {
        let (_, d) = self.ask(ipc::OP_V6, [0; 3], &[], 500).ok()?;
        let t = String::from_utf8_lossy(&d).into_owned();
        let mut l = t.lines().map(String::from);
        let mut next = || l.next().unwrap_or_default();
        Some(V6 { link: next(), address: next(), router: next(), temporary: next(), resolvers: next(), answered: next(), dhcp: next() })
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

/// Test builds: a well-formed frame to damage. Kinds: TCP SYN to the server port, TCP segment with data to any
/// port, a DHCP-like answer, a DNS-like answer, ICMP echo, IPv4 with options, ARP, a fragment, IPv6.
#[cfg(feature = "test-serial")]
fn junk_template(kind: u8, mac: [u8; 6], me: [u8; 4], peer: [u8; 4], port: u16, rnd: &mut impl FnMut() -> u64) -> Vec<u8> {
    let mut f = Vec::with_capacity(400);
    f.extend_from_slice(&mac);
    f.extend_from_slice(&[0x52, 0x55, 0x0a, 0x00, 0x02, 0x02]);
    let ip = |f: &mut Vec<u8>, proto: u8, ihl_words: u8, frag: u16, body: &[u8]| {
        let hl = ihl_words as usize * 4;
        let mut h = vec![0u8; hl];
        h[0] = 0x40 | ihl_words;
        h[2..4].copy_from_slice(&((hl + body.len()) as u16).to_be_bytes());
        h[6..8].copy_from_slice(&frag.to_be_bytes());
        h[8] = 64; h[9] = proto;
        h[12..16].copy_from_slice(&peer); h[16..20].copy_from_slice(&me);
        for b in h[20..].iter_mut() { *b = 1; }
        f.extend_from_slice(&[0x08, 0x00]);
        f.extend_from_slice(&h);
        f.extend_from_slice(body);
    };
    match kind {
        0 | 1 => {
            let mut t = vec![0u8; 20];
            t[0..2].copy_from_slice(&(40000 + (rnd() % 1000) as u16).to_be_bytes());
            let dport = if kind == 0 { port } else { rnd() as u16 };
            t[2..4].copy_from_slice(&dport.to_be_bytes());
            t[4..8].copy_from_slice(&(rnd() as u32).to_be_bytes());
            t[12] = 0x50 | if rnd() % 3 == 0 { 0xF0 } else { 0 };
            t[13] = if kind == 0 { 0x02 } else { (rnd() as u8) | 0x10 };
            t[14..16].copy_from_slice(&8192u16.to_be_bytes());
            let n = (rnd() % 200) as usize;
            t.extend(fillv(rnd, n));
            ip(&mut f, 6, 5, 0, &t);
        }
        2 | 3 => {
            let (sp, dp) = if kind == 2 { (67u16, 68u16) } else { (53, 40000 + (rnd() % 25000) as u16) };
            let mut body = if kind == 2 {
                let mut b = vec![0u8; 240];
                b[0] = 2; b[1] = 1; b[2] = 6;
                b[16..20].copy_from_slice(&me);
                b[236..240].copy_from_slice(&[99, 130, 83, 99]);
                b
            } else {
                let mut b = vec![0u8; 12];
                b[2] = 0x81; b[3] = 0x80;
                b[4..6].copy_from_slice(&((rnd() % 4) as u16).to_be_bytes());
                b[6..8].copy_from_slice(&((rnd() % 40) as u16).to_be_bytes());
                b
            };
            // Options or records: random bytes with pointers and length bytes that point anywhere.
            let n = (rnd() % 120) as usize;
            body.extend(fillv(rnd, n));
            if rnd() % 2 == 0 { body.extend_from_slice(&[0xC0, 0x0C, 0xC0, 0x0C]); }
            let mut u = vec![0u8; 8];
            u[0..2].copy_from_slice(&sp.to_be_bytes()); u[2..4].copy_from_slice(&dp.to_be_bytes());
            u[4..6].copy_from_slice(&((8 + body.len()) as u16).to_be_bytes());
            u.extend(body);
            ip(&mut f, 17, 5, 0, &u);
        }
        4 => { let mut m = vec![8, 0, 0, 0]; let n = (rnd() % 1000) as usize; m.extend(fillv(rnd, 4 + n)); ip(&mut f, 1, 5, 0, &m); }
        5 => { let n = 8 + (rnd() % 64) as usize; let b = fillv(rnd, n); ip(&mut f, (rnd() % 3) as u8 * 5 + 1, 15, 0, &b); }
        6 => {
            f.extend_from_slice(&[0x08, 0x06, 0, 1, 8, 0, 6, 4, 0, (rnd() % 3) as u8]);
            f.extend_from_slice(&[0x52, 0x55, 0x0a, 0x00, 0x02, 0x02]); f.extend_from_slice(&peer);
            f.extend_from_slice(&mac); f.extend_from_slice(&me);
        }
        7 => { let n = 8 + (rnd() % 64) as usize; let b = fillv(rnd, n); ip(&mut f, 17, 5, 0x2000 | (rnd() % 0x1FFF) as u16, &b); }
        _ => { f.extend_from_slice(&[0x86, 0xdd]); let n = 40 + (rnd() % 80) as usize; f.extend(fillv(rnd, n)); f[14] = 0x60; }
    }
    f
}

#[cfg(feature = "test-serial")]
fn fillv(rnd: &mut impl FnMut() -> u64, n: usize) -> Vec<u8> { (0..n).map(|_| rnd() as u8).collect() }

/// Test builds: sets the IPv4 header checksum and the TCP, UDP or ICMP checksum of a frame, as far as it holds them.
#[cfg(feature = "test-serial")]
fn junk_checksums(f: &mut [u8]) {
    fn sum(b: &[u8], mut s: u32) -> u32 { for c in b.chunks(2) { s += u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]) as u32; } s }
    fn fold(mut s: u32) -> u16 { while s >> 16 != 0 { s = (s & 0xFFFF) + (s >> 16); } !(s as u16) }
    if f.len() < 34 || f[12..14] != [0x08, 0x00] { return; }
    let hl = ((f[14] & 0x0F) as usize * 4).max(20);
    if f.len() < 14 + hl { return; }
    f[24] = 0; f[25] = 0;
    let c = fold(sum(&f[14..14 + hl], 0));
    f[24..26].copy_from_slice(&c.to_be_bytes());
    let (proto, src, dst) = (f[23], [f[26], f[27], f[28], f[29]], [f[30], f[31], f[32], f[33]]);
    let l4 = 14 + hl;
    let at = match proto { 6 => 16, 17 => 6, 1 => 2, _ => return };
    if f.len() < l4 + at + 2 { return; }
    f[l4 + at] = 0; f[l4 + at + 1] = 0;
    let len = f.len() - l4;
    let mut s = if proto == 1 { 0 } else { sum(&src, sum(&dst, proto as u32 + len as u32)) };
    s = sum(&f[l4..], s);
    let c = fold(s);
    f[l4 + at..l4 + at + 2].copy_from_slice(&c.to_be_bytes());
}

// SAFETY: `repr(C)`, only integers, floats and byte arrays.
unsafe impl proc::Plain for Ctl {}
fn read_ctl(pid: u32, at: u64) -> Option<Ctl> {
    let c: Ctl = proc::peek_plain(pid, at)?;
    (c.magic == ipc::MAGIC && c.version == ipc::VERSION).then_some(c)
}

pub fn parse_ip(s: &str) -> Option<[u8; 4]> {
    let p: Vec<u8> = s.split('.').filter_map(|x| x.parse().ok()).collect();
    if p.len() == 4 && s.split('.').count() == 4 { Some([p[0], p[1], p[2], p[3]]) } else { None }
}
