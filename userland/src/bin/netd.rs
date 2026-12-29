//! The network service: the TCP/IP stack and the HTTP server, outside the kernel.
//!
//! smoltcp 0.12 (open source, 0BSD) does ARP, IPv4, the DHCP client, ICMP, UDP, DNS and TCP (retransmission,
//! congestion control, window scaling). Everything that parses packets from the network runs here, in a
//! process under the network account with a system-call filter that leaves it the console, memory and
//! messages: no files, devices, processes or sockets. A frame that breaks the stack ends this process; the
//! kernel starts it again.
//!
//! The kernel keeps the adapter and the firewall: it copies each frame the firewall admits into the receive
//! ring, and sends what this process puts in the transmit ring. The shell's `net` commands arrive as
//! requests, and the HTTP server asks the kernel for each `/public` file. The protocol is in `abi/netipc.rs`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use aurora_userland::netipc::{self as ipc, Ctl};
use aurora_userland::sysabi::{self as s};
use aurora_userland::*;
use netproto::dhcp6;
use core::ptr::{addr_of, addr_of_mut, read_volatile as rv, write_volatile as wv};
use core::sync::atomic::{fence, AtomicBool, Ordering};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{self, ChecksumCapabilities, DeviceCapabilities, Medium};
use smoltcp::socket::{dhcpv4, icmp, tcp, udp};
use smoltcp::time::{Duration, Instant};
use smoltcp::wire::{DhcpOption, DhcpRepr, EthernetAddress, HardwareAddress, Icmpv4Packet, Icmpv4Repr, Icmpv6Packet, Icmpv6Repr, IpAddress, IpCidr, Ipv4Address, Ipv6Address};
use netproto::filter::{addr_str, as_v4, endpoint_str, Addr};
use netproto::{mdns, ndp};
entry!(main);

#[global_allocator]
static ALLOC: GrowHeap = GrowHeap::new(1 << 20, 16 << 20);
const STACK_BYTES: usize = 512 << 10;
/// Longest sleep between polls when smoltcp has no timer due sooner.
const IDLE_MS: u64 = 50;
/// The same on a network where nothing moved for [`QUIET_AFTER_MS`]: what netd times itself (router solicitations,
/// leases, address checks) may come that late then. The radio and a VPN tunnel keep the short one.
const QUIET_MS: u64 = 500;
const QUIET_AFTER_MS: u64 = 5_000;
/// What a frame grows by over the radio (the air header, the 802.11 header, LLC/SNAP and CCMP).
const AIR_EXTRA: usize = 52;
/// The packet size smoltcp is given for links of `mtu`. It fills IPv4 fragments to the brim, but every one of them
/// except the last must hold a multiple of 8 bytes, as offsets count in eights: at 1500 that comes out by itself.
const fn even(mtu: usize) -> usize { mtu - (mtu - 20) % 8 }
/// Frames a peer may send before it waits for an answer, per connection.
const BURST: usize = 16;

static mut CTL: *mut Ctl = core::ptr::null_mut();
fn ctl() -> *mut Ctl { unsafe { CTL } }
macro_rules! get { ($f:ident) => { { #[allow(unused_unsafe)] let v = unsafe { rv(addr_of!((*ctl()).$f)) }; v } }; }
macro_rules! put { ($f:ident, $v:expr) => { unsafe { wv(addr_of_mut!((*ctl()).$f), $v) } }; }

fn bail(why: &str) -> ! {
    Line::new().s("netd: ").s(why).say();
    exit(1)
}

fn map(bytes: usize, populate: bool) -> *mut u8 {
    match mmap_anon(bytes, true, populate) { Ok(p) => p, Err(_) => bail("out of memory") }
}

type Msg = [u8; s::MSG_MAX + 4];

/// init asked netd to stop.
static STOP: AtomicBool = AtomicBool::new(false);

/// Waits up to `ms` for a message from the kernel; returns its kind (0 for none) and length (at `buf[4..]`).
fn wait_kernel(ms: u64, buf: &mut Msg) -> (u8, usize) {
    match msg_recv_wait(buf, ms) {
        Ok((0, n)) if n > 0 => (buf[4], n),
        Ok((from, n)) if svc::asked_to_stop(from, &buf[4..4 + n]) => { STOP.store(true, Ordering::Relaxed); (0, 0) }
        _ => (0, 0),
    }
}

fn now() -> Instant { Instant::from_millis(uptime_ms() as i64) }
/// An address of either family for smoltcp.
fn ip_of(a: &Addr) -> IpAddress { match as_v4(a) { Some(x) => v4(x), None => IpAddress::Ipv6(Ipv6Address::from(*a)) } }
fn v4(a: [u8; 4]) -> IpAddress { IpAddress::Ipv4(Ipv4Address::from(a)) }
fn oct(a: Ipv4Address) -> [u8; 4] { a.octets() }
/// A peer for the kernel: IPv4 in one argument (`ipc::peer_arg`); IPv6 as `ipc::PEER_V6 | port` with the
/// address (16 bytes) at the start of the answer's payload.
fn peer_words(a: IpAddress, port: u16) -> (u64, Vec<u8>) {
    match a {
        IpAddress::Ipv4(x) => (ipc::peer_arg(x.octets(), port), Vec::new()),
        IpAddress::Ipv6(x) => (ipc::PEER_V6 | port as u64, x.octets().to_vec()),
    }
}
fn ip_str(a: &[u8; 4]) -> String { format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3]) }

// ---------------------------------------------------------------- frame rings
/// `ra` keeps the last IPv6 router advertisement seen, `claims` the last neighbour messages: smoltcp passes them by,
/// netd reads them itself.
/// `radio` is the Wi-Fi station, once a scan or join has turned it on.
struct Rings { rx: *mut u8, tx: *mut u8, tx_full: u64, /** Router advertisements not read yet. */ ra: Vec<Vec<u8>>, claims: Vec<Vec<u8>>, radio: Option<Radio>,
    /// While others may find this computer by its name: what came to the multicast DNS port.
    names: Option<VecDeque<Vec<u8>>>,
    /// Packets inside the VPN tunnel that the firewall let through, without the header they were judged with: those
    /// from the peer, for the tunnel's stack, and those to encrypt.
    tun_in: VecDeque<Vec<u8>>, tun_out: VecDeque<Vec<u8>> }

/// Packets of the tunnel waiting at each step (`ipc::SLOTS`); more are dropped, as on a full link.
const TUN_QUEUE: usize = ipc::SLOTS;
/// Multicast DNS packets waiting to be read; more are dropped, their senders ask again.
const NAMES_QUEUE: usize = 32;

impl Rings {
    fn slot(base: *mut u8, i: u32) -> *mut u8 { unsafe { base.add((i as usize % ipc::SLOTS) * ipc::SLOT_BYTES) } }
    /// The next frame and its slot flag (`ipc::SLOT_*`).
    fn recv(&mut self) -> Option<(Vec<u8>, u8)> {
        loop {
            let rd = get!(rx_rd);
            if rd == get!(rx_wr) { return None; }
            fence(Ordering::SeqCst);
            let p = Self::slot(self.rx, rd);
            let len = unsafe { rv(p as *const u32) } as usize;
            let flag = unsafe { rv(p.add(4)) };
            let frame = (len >= 14 && len <= ipc::FRAME_MAX).then(|| unsafe { core::slice::from_raw_parts(p.add(8), len) }.to_vec());
            fence(Ordering::SeqCst);
            put!(rx_rd, rd.wrapping_add(1));
            // From the link in use only: what comes over the wire while on Wi-Fi is another network's.
            let ours = flag == ipc::SLOT_ADMITTED || (flag == ipc::SLOT_WIRE && !self.on_air());
            if let Some(f) = frame.as_ref().filter(|f| ours && f.len() > 54 && f[12..14] == [0x86, 0xdd] && f[20] == 58) {
                match f[54] {
                    134 if self.ra.len() < 8 => self.ra.push(f.clone()),
                    135 | 136 if self.claims.len() < 32 => self.claims.push(f.clone()),
                    _ => {}
                }
            }
            // What is for `name_step` is not for smoltcp, which has no socket on that port and is in no group.
            if let (Some(f), Some(q)) = (frame.as_ref().filter(|_| ours), self.names.as_mut()) {
                if netproto::filter::classify(f).is_some_and(|p| p.proto == netproto::filter::Proto::Udp && p.dport == Some(mdns::PORT)) {
                    if q.len() < NAMES_QUEUE { q.push_back(f.clone()); }
                    continue;
                }
            }
            if let Some(f) = frame { return Some((f, flag)); }
        }
    }
    /// Sends a frame over the link in use. Over the radio, the firewall judges it before it is encrypted
    /// (`ipc::SLOT_JUDGE_OUT`).
    fn send_link(&mut self, f: &[u8]) { let flag = if self.on_air() { ipc::SLOT_JUDGE_OUT } else { ipc::SLOT_WIRE }; self.send(f, flag); }
    /// Hands a packet of the VPN tunnel to the firewall (`ipc::SLOT_TUN_IN` or `SLOT_TUN_OUT`), with an Ethernet header
    /// that says no more than its protocol.
    fn judge(&mut self, p: &[u8], flag: u8) {
        let mut f = vec![0u8; 14 + p.len()];
        f[12..14].copy_from_slice(if p[0] >> 4 == 6 { &[0x86, 0xdd] } else { &[0x08, 0x00] });
        f[14..].copy_from_slice(p);
        self.send(&f, flag);
    }
    fn room(&self) -> bool { get!(tx_wr).wrapping_sub(get!(tx_rd)) < ipc::SLOTS as u32 }
    fn send(&mut self, f: &[u8], flag: u8) {
        if !self.room() || f.len() > ipc::FRAME_MAX { self.tx_full += 1; return; }
        let wr = get!(tx_wr);
        let p = Self::slot(self.tx, wr);
        unsafe {
            core::ptr::copy_nonoverlapping(f.as_ptr(), p.add(8), f.len());
            wv(p as *mut u32, f.len() as u32);
            wv(p.add(4), flag);
        }
        fence(Ordering::SeqCst);
        put!(tx_wr, wr.wrapping_add(1));
        // The kernel may be waiting on a request: let it send the frame now.
        ring_kernel();
    }
}

struct Phy<'a>(&'a mut Rings);
/// A frame for the stack: False if it is not to have it (`netproto::tcp`).
fn fit(f: &mut [u8]) -> bool { !matches!(f.get(12..14), Some([8, 0] | [0x86, 0xDD])) || netproto::tcp::fit(&mut f[14..]) }
struct Rx(Vec<u8>);
struct Tx<'a>(&'a mut Rings);
impl phy::RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R { f(&self.0) }
}
impl phy::TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut b = vec![0u8; len];
        let r = f(&mut b);
        self.0.send_link(&b);
        r
    }
}
impl phy::Device for Phy<'_> {
    type RxToken<'b> = Rx where Self: 'b;
    type TxToken<'b> = Tx<'b> where Self: 'b;
    fn receive(&mut self, _: Instant) -> Option<(Rx, Tx<'_>)> {
        loop {
            let (mut p, flag) = self.0.recv()?;
            match flag {
                // Off the radio, decrypted, and admitted by the firewall.
                ipc::SLOT_ADMITTED => if fit(&mut p) { return Some((Rx(p), Tx(&mut *self.0))) },
                // Let out by the firewall: encrypt and send over the radio.
                ipc::SLOT_RELEASED => self.0.air_send(&p),
                // Inside the VPN tunnel: taken from here by `vpn_step`.
                ipc::SLOT_TUN_ADMITTED | ipc::SLOT_TUN_RELEASED if p.len() > 14 => {
                    let q = if flag == ipc::SLOT_TUN_ADMITTED { &mut self.0.tun_in } else { &mut self.0.tun_out };
                    if q.len() < TUN_QUEUE && (flag == ipc::SLOT_TUN_RELEASED || netproto::tcp::fit(&mut p[14..])) { q.push_back(p[14..].to_vec()); }
                }
                ipc::SLOT_WIRE if p[12..14] == ipc::ETH_AIR.to_be_bytes() => self.0.air_in(&p),
                // While joined to a network the interface follows the radio, not the wire.
                ipc::SLOT_WIRE if !self.0.on_air() => if fit(&mut p) { return Some((Rx(p), Tx(&mut *self.0))) },
                _ => {}
            }
        }
    }
    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> { if self.0.room() { Some(Tx(&mut *self.0)) } else { None } }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ethernet;
        // Over the radio a frame grows by the air header, the 802.11 header, LLC/SNAP and CCMP (52 bytes in all).
        // smoltcp asks once, as the interface is made: `relink` makes a new one.
        c.max_transmission_unit = 14 + even(if self.0.on_air() { ipc::FRAME_MAX - 14 - AIR_EXTRA } else { ipc::FRAME_MAX - 14 });
        // The window a connection offers, in full frames: half of what the adapter's ring and the kernel's mailbox
        // hold (32). With 1 every transfer sent one frame and waited for its answer.
        c.max_burst_size = Some(BURST);
        c
    }
}

// ---------------------------------------------------------------- the stack
/// Answers are kept for their records' TTL (the smallest along a CNAME chain), at most a day; a name that does not
/// exist for the SOA's negative TTL, at most an hour, or `DNS_NEGATIVE_S` without one; up to `DNS_CACHE` names.
const DNS_TTL_MAX_S: u64 = 86_400;
const DNS_NEGATIVE_MAX_S: u64 = 3_600;
const DNS_NEGATIVE_S: u64 = 10;
const DNS_CACHE: usize = 32;
/// How long an expired answer may still be used when no server answers, and how long it is then kept (RFC 8767).
const DNS_STALE_S: u64 = 86_400;
const DNS_STALE_TTL_S: u64 = 30;
/// A cached answer: A records (`six` false, addresses mapped) or AAAA records.
/// `until`: fresh until then. A found name is kept `DNS_STALE_S` longer (`stale`), to answer with when no server
/// does (RFC 8767).
struct Cached { name: String, six: bool, addrs: Vec<netproto::filter::Addr>, until: u64, stale: u64 }

/// A socket, and which interface it is on: the network's, or the VPN tunnel's (`tun`), which has sockets of its own.
#[derive(Clone, Copy, PartialEq, Eq)]
struct At { tun: bool, h: SocketHandle }

/// An HTTP server connection: its socket, the request so far, the answer and how much of it went out.
struct Conn { h: At, req: Vec<u8>, out: Vec<u8>, sent: usize, closing: bool, peer: String, waiting: Option<(String, String, u32)> }
/// Connections of the HTTP server through the VPN.
const SERVE_TUN: usize = 2;
struct Server { port: u16, conns: Vec<Conn>, hits: u64 }

/// A program's connection (`CALL_NET_*`): the kernel names it by id and keeps who owns it.
/// `udp` is the far end of a UDP connection, or for a UDP listener (`any`) the sender of the last datagram.
/// A TCP listener keeps its waiting sockets in `backlog` (`h` is the first of them), those on the VPN tunnel among
/// them while it is up. A UDP listener then has a second socket there, `other`; `h` is the one the last datagram came
/// to, and the answer leaves by.
struct AppSock { id: u32, h: At, udp: Option<(IpAddress, u16)>, any: bool, other: Option<At>, listen: Option<(u16, Vec<At>)>, closing: Option<u64> }
/// Most program connections netd keeps (the kernel's limit is the same).
const APP_SOCKS: usize = 32;

/// A DHCP client that sends `options` along.
fn dhcp_client(options: &'static [DhcpOption<'static>]) -> dhcpv4::Socket<'static> { let mut s = dhcpv4::Socket::new(); s.set_outgoing_options(options); s }

struct Net {
    rings: Rings,
    iface: Interface,
    sockets: SocketSet<'static>,
    /// The DHCP client; None while the admin set a static address.
    dhcp: Option<SocketHandle>,
    /// The client was started again to tell the server a name: the address of the lease it had stays until it has one
    /// again, or until that lease ends. When that is, for the lease in use.
    dhcp_again: bool, lease_end: u64,
    /// This computer's name on the link, and what is told to the DHCP server of it.
    host: mdns::Host, told: &'static [DhcpOption<'static>],
    /// The DHCP server's resolver, asked over UDP port 53.
    dns: Vec<[u8; 4]>,
    /// The resolver the admin named (`net dns server`), with its port; it takes the place of DHCP's.
    dns_manual: Option<(Addr, u16)>,
    /// The resolvers IPv6 routers advertise, and when each ends; and the one that answered last.
    dns6: Vec<(Addr, u64)>, dns_from: Option<Addr>,
    /// xorshift state for DNS message ids, seeded at start from the kernel's random seed.
    rng: u64,
    ip: [u8; 4],
    dns_cache: Vec<Cached>, dns_hits: u64, dns_misses: u64,
    next_port: u16,
    serve: Option<Server>,
    lines: VecDeque<(u8, String)>,
    fetch_base: *const u8,
    fetch_seq: u32,
    vpn: Option<Vpn>,
    apps: Vec<AppSock>,
    next_sock: u32,
    /// IPv6: the adapter's MAC, the link-local address, the networks and routers of the link with this machine's
    /// addresses, the router the default route goes to, and the router solicitations sent.
    mac: [u8; 6],
    ll6: [u8; 16],
    nets6: ndp::Nets,
    /// Which of these another machine does not have (RFC 4862 duplicate address detection).
    checks6: ndp::Checks,
    router6: Option<[u8; 16]>,
    /// The DHCPv6 client, what the routers want it to ask for, and its socket (port 546) once it has asked.
    dhcp6: dhcp6::Client, want6: dhcp6::Want, dhcp6_sock: Option<SocketHandle>,
    rs_sent: u32, rs_at: u64, ra_seen: bool,
}

impl Net {
    /// The sockets of the network's interface, or of the tunnel's. A socket on the tunnel never outlives it
    /// (`vpn_down` takes them away).
    fn set(&mut self, tun: bool) -> &mut SocketSet<'static> { match self.vpn.as_mut() { Some(v) if tun => &mut v.sockets, _ => &mut self.sockets } }
    fn tcp(&mut self, a: At) -> &mut tcp::Socket<'static> { self.set(a.tun).get_mut(a.h) }
    fn udp(&mut self, a: At) -> &mut udp::Socket<'static> { self.set(a.tun).get_mut(a.h) }
    fn add<T: smoltcp::socket::AnySocket<'static>>(&mut self, tun: bool, s: T) -> At { At { tun, h: self.set(tun).add(s) } }
    fn drop_sock(&mut self, a: At) { self.set(a.tun).remove(a.h); }
    fn connect(&mut self, a: At, to: (IpAddress, u16), lp: u16) -> Result<(), String> {
        let (iface, set) = match self.vpn.as_mut() { Some(v) if a.tun => (&mut v.iface, &mut v.sockets), _ => (&mut self.iface, &mut self.sockets) };
        set.get_mut::<tcp::Socket>(a.h).connect(iface.context(), to, lp).map_err(|e| format!("connect: {:?}", e))
    }
    /// Whether traffic to `dst` goes through the VPN tunnel. An error when it must and cannot: it never goes past it.
    fn via(&self, dst: &Addr) -> Result<bool, String> {
        let Some(v) = self.vpn.as_ref().filter(|v| !v.looking) else { return Ok(false) };
        let links: Vec<wgproto::Net> = self.iface.ip_addrs().iter().map(|c| match c {
            IpCidr::Ipv4(c) => (netproto::filter::v4(c.address().octets()), 96 + c.prefix_len()),
            IpCidr::Ipv6(c) => (c.address().octets(), c.prefix_len()),
        }).collect();
        if !wgproto::through(dst, &v.conf.allowed, &links) { return Ok(false); }
        let four = as_v4(dst).is_some();
        if v.conf.addresses.iter().any(|a| wgproto::is_v4(&a.0) == four) { Ok(true) } else { Err(format!("the VPN has no IPv{} address", if four { 4 } else { 6 })) }
    }
    /// A local port nobody has: not the VPN's nor a UDP listener's.
    fn port(&mut self) -> u16 {
        loop {
            self.next_port = if self.next_port >= 65000 { 49152 } else { self.next_port + 1 };
            let p = self.next_port;
            if self.vpn.as_ref().is_none_or(|v| v.port != p) && !self.apps.iter().any(|a| a.any && self.port_of(a) == p) { return p; }
        }
    }
    fn event(&mut self, l: String) { self.lines.push_back((ipc::LOG_EVENT, l)); }

    fn poll(&mut self) {
        self.iface.poll(now(), &mut Phy(&mut self.rings), &mut self.sockets);
        self.vpn_step();
        self.wifi_step();
        self.name_step();
        let Some(dhcp) = self.dhcp else { return };
        let ev = match self.sockets.get_mut::<dhcpv4::Socket>(dhcp).poll() {
            None => None,
            Some(dhcpv4::Event::Deconfigured) => Some(None),
            Some(dhcpv4::Event::Configured(c)) => {
                let lease = c.packet.as_ref().and_then(|p| DhcpRepr::parse(p).ok()).and_then(|r| r.lease_duration);
                Some(Some((c.address, c.router, c.dns_servers.iter().map(|d| oct(*d)).collect::<Vec<_>>(), c.server.address, lease)))
            }
        };
        match ev {
            None => if self.dhcp_again && uptime_ms() >= self.lease_end { self.dhcp_again = false; self.lease_lost(); },
            // Started again (`name_said`): the lease is still good.
            Some(None) if self.dhcp_again => {}
            Some(None) => self.lease_lost(),
            Some(Some((addr, router, dns, server, lease))) => {
                self.iface.update_ip_addrs(|a| { a.retain(|c| !matches!(c, IpCidr::Ipv4(_))); let _ = a.push(IpCidr::Ipv4(addr)); });
                match router { Some(r) => { let _ = self.iface.routes_mut().add_default_ipv4_route(r); } None => { self.iface.routes_mut().remove_default_ipv4_route(); } }
                self.dhcp_again = false;
                self.lease_end = uptime_ms() + u64::from(lease.unwrap_or(u32::MAX)) * 1000;
                self.ip = oct(addr.address());
                let router = router.map(oct).unwrap_or([0; 4]);
                // Every resolver the server named (smoltcp keeps up to 3); the first is the one reported.
                let dns_ip = dns.first().copied().unwrap_or([0; 4]);
                self.dns = dns;
                put!(prefix, addr.prefix_len() as u32);
                put!(router, router);
                self.tell_dns();
                put!(server, oct(server));
                put!(lease, lease.unwrap_or(ipc::NO_LEASE));
                fence(Ordering::SeqCst);
                put!(ip, self.ip);
                self.event(format!("dhcp: lease {}/{} from {}, router {}, dns {}, {} (smoltcp dhcpv4 in netd)", ip_str(&self.ip), addr.prefix_len(), ip_str(&oct(server)),
                    ip_str(&router), ip_str(&dns_ip), lease.map(|l| format!("{} h", l / 3600)).unwrap_or_else(|| String::from("no lease time"))));
            }
        }
    }

    fn lease_lost(&mut self) {
        self.iface.update_ip_addrs(|a| a.retain(|c| !matches!(c, IpCidr::Ipv4(_))));
        self.iface.routes_mut().remove_default_ipv4_route();
        if self.ip != [0; 4] { self.event(String::from("dhcp: lease lost")); }
        self.ip = [0; 4];
        put!(ip, [0; 4]);
    }

    /// Milliseconds until the stack's next timer, the tunnel's included; at most `most`.
    fn delay(&mut self, most: u64) -> u64 {
        let most = self.host.wake().map_or(most, |t| most.min(t.saturating_sub(uptime_ms())));
        let ms = |d: Option<Duration>| d.map_or(most, |d| d.total_millis());
        let own = ms(self.iface.poll_delay(now(), &self.sockets));
        own.min(self.vpn.as_mut().map_or(most, |v| ms(v.iface.poll_delay(now(), &v.sockets)))).min(most).max(1)
    }

    /// Polls until `f` gives an answer or `ms` pass, sleeping until smoltcp's next timer or a kernel wake-up.
    fn until<T>(&mut self, ms: u64, mut f: impl FnMut(&mut Self) -> Option<T>) -> Option<T> {
        let end = uptime_ms() + ms;
        loop {
            self.poll();
            if let Some(v) = f(self) { return Some(v); }
            let t = uptime_ms();
            if t > end { return None; }
            let delay = self.delay(5);
            let mut b: Msg = [0; s::MSG_MAX + 4];
            wait_kernel(delay.min(end - t + 1), &mut b);
        }
    }

    fn remember(&mut self, name: &str, six: bool, addrs: Vec<Addr>, secs: u64) {
        let key = name.to_ascii_lowercase();
        self.dns_cache.retain(|c| c.name != key || c.six != six);
        if self.dns_cache.len() >= DNS_CACHE { self.dns_cache.remove(0); }
        let until = uptime_ms() + secs * 1000;
        let stale = if addrs.is_empty() { until } else { until + DNS_STALE_S * 1000 };
        self.dns_cache.push(Cached { name: key, six, addrs, until, stale });
    }

    /// The resolver reported to the kernel is the first IPv4 one asked.
    fn tell_dns(&self) { put!(dns, self.resolvers().iter().find_map(|r| as_v4(&r.0)).unwrap_or_default()); }

    /// The resolvers asked, with their ports: the admin's, or those DHCP and the IPv6 routers named, by turns, so
    /// that the second try goes the other way where there are both.
    /// While the VPN is up with resolvers of its own, only those are asked: the network's would learn every name.
    fn resolvers(&self) -> Vec<(Addr, u16)> {
        if let Some(m) = self.dns_manual { return vec![m]; }
        if let Some(v) = self.vpn.as_ref().filter(|v| !v.looking && !v.conf.dns.is_empty()) { return v.conf.dns.iter().map(|d| (*d, netproto::dns::PORT)).collect(); }
        let (mut four, mut six) = (self.dns.iter().map(|d| netproto::filter::v4(*d)), self.dns6.iter().map(|d| d.0).chain(self.dhcp6.dns().iter().copied().filter(|d| !self.dns6.iter().any(|x| x.0 == *d))).filter(|d| self.usable6().next().is_some() || ndp::is_link_local(d)));
        let mut all = Vec::new();
        loop {
            let (a, b) = (four.next(), six.next());
            if a.is_none() && b.is_none() { return all; }
            all.extend(a.into_iter().chain(b).map(|d| (d, netproto::dns::PORT)));
        }
    }

    /// Addresses of `name` (A records, mapped, or with `six` AAAA records), the milliseconds the lookup took, and
    /// the seconds left when it came from the cache.
    fn resolve(&mut self, name: &str, six: bool) -> Result<(Vec<Addr>, u64, Option<u64>), String> { self.resolve_in(name, six, 5000) }

    /// `resolve` within `budget` ms.
    fn resolve_in(&mut self, name: &str, six: bool, budget: u64) -> Result<(Vec<Addr>, u64, Option<u64>), String> {
        if name.is_empty() || name.len() > 253 { return Err(String::from("bad name")); }
        let key = name.to_ascii_lowercase();
        let t = uptime_ms();
        self.dns_cache.retain(|c| c.stale > t);
        if let Some(c) = self.dns_cache.iter().find(|c| c.name == key && c.six == six && c.until > t) {
            self.dns_hits += 1;
            if c.addrs.is_empty() { return Err(format!("{}: name not found (cached)", name)); }
            return Ok((c.addrs.clone(), 0, Some((c.until - t) / 1000)));
        }
        if mdns::is_local(&key) { return self.ask_link(&key, six, budget); }
        let servers = self.resolvers();
        if servers.is_empty() { return Err(String::from("no DNS server (neither DHCP nor an IPv6 router named one)")); }
        self.dns_misses += 1;
        // Two tries of half the time each (2.5 s), with a fresh random id, going round the servers; an answer that is
        // not ours counts as no answer.
        let mut last = String::new();
        // One budget (5 s) for every try, UDP and TCP: the kernel gives up on netd 3 s after that.
        let end = t + budget;
        for attempt in 0..2 {
            let left = end.saturating_sub(uptime_ms());
            if left < 100 { break; }
            let (server, sport) = servers[attempt % servers.len()];
            self.rng ^= self.rng << 13; self.rng ^= self.rng >> 7; self.rng ^= self.rng << 17;
            let id = (self.rng >> 24) as u16;
            let q = if six { netproto::dns::query6(id, name) } else { netproto::dns::query(id, name) }.map_err(|_| format!("bad name {}", name))?;
            let mut reply = match self.udp_ask(server, sport, &q, left.min(budget / 2)) { Ok(r) => r, Err(e) => { last = e; continue } };
            // A cut answer (TC) is asked again over TCP, as RFC 7766 says: a 2-byte length, then the message.
            if netproto::dns::truncated(&reply) {
                let mut framed = (q.len() as u16).to_be_bytes().to_vec();
                framed.extend_from_slice(&q);
                let left = end.saturating_sub(uptime_ms());
                if left < 100 { last = String::from("no time left for TCP"); break; }
                match self.tcp_exchange(server, sport, &framed, left) {
                    Ok((d, _, _)) if d.len() >= 2 && d.len() >= 2 + u16::from_be_bytes([d[0], d[1]]) as usize => {
                        let n = u16::from_be_bytes([d[0], d[1]]) as usize;
                        reply = d[2..2 + n].to_vec();
                        self.event(format!("dns: the answer for {} was cut over UDP; asked again over TCP ({} bytes)", name, n));
                    }
                    Ok(_) => { last = String::from("a short answer over TCP"); continue }
                    Err(e) => { last = format!("over TCP: {}", e); continue }
                }
            }
            // Both families read into one shape: addresses (IPv4 ones mapped) or a missing name.
            let answer = if six {
                netproto::dns::parse6(&reply, id, name).map(|a| match a {
                    netproto::dns::Answer6::Addresses { addrs, ttl, .. } => Ok((addrs, ttl)),
                    netproto::dns::Answer6::Missing { nxdomain, ttl } => Err((nxdomain, ttl)),
                })
            } else {
                netproto::dns::parse(&reply, id, name).map(|a| match a {
                    netproto::dns::Answer::Addresses { addrs, ttl, .. } => Ok((addrs.into_iter().map(netproto::filter::v4).collect(), ttl)),
                    netproto::dns::Answer::Missing { nxdomain, ttl } => Err((nxdomain, ttl)),
                })
            };
            match answer {
                Ok(Ok((addrs, ttl))) => {
                    self.dns_from = Some(server);
                    // The records' own TTL, within a day; 0 means use once and keep nothing.
                    let keep = (ttl as u64).min(DNS_TTL_MAX_S);
                    if keep > 0 { self.remember(name, six, addrs.clone(), keep); }
                    return Ok((addrs, uptime_ms() - t, None));
                }
                Ok(Err((nxdomain, ttl))) => {
                    // RFC 2308: as long as the zone's SOA says, within an hour; without one, DNS_NEGATIVE_S.
                    self.remember(name, six, Vec::new(), ttl.map_or(DNS_NEGATIVE_S, |t| (t as u64).min(DNS_NEGATIVE_MAX_S)));
                    return Err(format!("{}: {}", name, if nxdomain { "name not found" } else if six { "no IPv6 address" } else { "no IPv4 address" }));
                }
                Err(netproto::dns::Error::Server(c)) => return Err(format!("{}: the DNS server answered with error {}", name, c)),
                Err(e) => last = format!("unusable DNS answer: {:?}", e),
            }
        }
        // No server answered: an expired answer is better than none (RFC 8767), kept 30 s more so the next
        // lookups do not wait again.
        let now = uptime_ms();
        if let Some(c) = self.dns_cache.iter().find(|c| c.name == key && c.six == six && !c.addrs.is_empty() && c.stale > now) {
            let (addrs, age, stale) = (c.addrs.clone(), now.saturating_sub(c.until) / 1000, c.stale);
            self.event(format!("dns: no answer for {}; using its answer that expired {} s ago (RFC 8767)", name, age));
            self.remember(name, six, addrs.clone(), DNS_STALE_TTL_S);
            // The stale window does not grow by being used.
            if let Some(c) = self.dns_cache.last_mut() { c.stale = stale.max(c.until); }
            return Ok((addrs, now - t, None));
        }
        Err(format!("no DNS answer for {} within {} s ({})", name, budget.div_ceil(1000), last))
    }

    /// A name that ends in `.local`: the machines on the link are asked who has it, three times at most, and no DNS server
    /// is (RFC 6762 §3): it would learn a name that is none of its business.
    fn ask_link(&mut self, name: &str, six: bool, budget: u64) -> Result<(Vec<Addr>, u64, Option<u64>), String> {
        if self.host.known() && self.host.name().eq_ignore_ascii_case(name) {
            return Ok((self.host.addrs().iter().copied().filter(|a| as_v4(a).is_none() == six).collect(), 0, None));
        }
        let t = uptime_ms();
        self.dns_misses += 1;
        let id = self.sock_mdns()?;
        let mut found = None;
        for (n, wait) in [250u64, 1000, 1750].into_iter().enumerate() {
            let left = (t + budget).saturating_sub(uptime_ms()).min(wait);
            if left == 0 { break; }
            self.rng ^= self.rng << 13; self.rng ^= self.rng >> 7; self.rng ^= self.rng << 17;
            let qid = (self.rng >> 24) as u16;
            if let Err(e) = self.sock_send(id, &mdns::question(qid, name)) { self.sock_close(id); return Err(e); }
            found = self.until(left, |net| {
                let h = net.apps.iter().find(|a| a.id == id)?.h;
                while let Ok((b, m)) = net.udp(h).recv() { if m.endpoint.port == mdns::PORT { if let Some(a) = mdns::addresses(b, qid, name, six) { return Some(a); } } }
                None
            });
            if found.is_some() || n == 2 { break; }
        }
        self.sock_close(id);
        let kind = if six { "no IPv6 address" } else { "no IPv4 address" };
        match found {
            Some((addrs, ttl)) => {
                self.remember(name, six, addrs.clone(), u64::from(ttl));
                if addrs.is_empty() { Err(format!("{}: {}", name, kind)) } else { Ok((addrs, uptime_ms() - t, None)) }
            }
            None => { self.remember(name, six, Vec::new(), DNS_NEGATIVE_S); Err(format!("no machine on the network answers to {}", name)) }
        }
    }

    fn udp_ask(&mut self, dst: Addr, dport: u16, data: &[u8], ms: u64) -> Result<Vec<u8>, String> {
        let mk = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0u8; 8192]);
        let tun = self.via(&dst)?;
        let h = self.add(tun, udp::Socket::new(mk(), mk()));
        let lp = self.port();
        let r = (|| {
            let s = self.udp(h);
            s.bind(lp).map_err(|e| format!("bind: {:?}", e))?;
            s.send_slice(data, (ip_of(&dst), dport)).map_err(|e| format!("send: {:?}", e))?;
            self.until(ms, |n| {
                match n.udp(h).recv() { Ok((b, m)) if m.endpoint.addr == ip_of(&dst) && m.endpoint.port == dport => Some(b.to_vec()), _ => None }
            }).ok_or_else(|| format!("no UDP reply from {} within {} ms", endpoint_str(&dst, dport), ms))
        })();
        self.drop_sock(h);
        r
    }

    /// Opens a TCP connection, sends `req` and reads until the peer closes (at most `ipc::RESP_MAX` bytes kept).
    /// A static IPv4 address in place of DHCP's lease (a != 0), or DHCP again (a = 0). See `ipc::OP_IFCONFIG`.
    fn ifconfig(&mut self, a: u64, b: u64, c: u64) -> String {
        self.iface.update_ip_addrs(|x| x.retain(|c| !matches!(c, IpCidr::Ipv4(_))));
        self.iface.routes_mut().remove_default_ipv4_route();
        let t = if a == 0 {
            // Already on DHCP (`net dhcp` again, or the kernel after a wake): start over for a fresh lease.
            match self.dhcp {
                None => self.dhcp = Some(self.sockets.add(dhcp_client(self.told))),
                Some(h) => self.sockets.get_mut::<dhcpv4::Socket>(h).reset(),
            }
            self.dhcp_again = false;
            self.ip = [0; 4];
            self.dns.clear();
            put!(ip, [0; 4]);
            String::from("ifconfig: eth0 back to DHCP")
        } else {
            if let Some(h) = self.dhcp.take() { self.sockets.remove(h); }
            let (ip, len, router, dns) = (ipc::arg_addr(a), ((a >> 32) as u8).min(32), ipc::arg_addr(b), ipc::arg_addr(c));
            self.iface.update_ip_addrs(|x| { let _ = x.push(IpCidr::new(v4(ip), len)); });
            if router != [0; 4] { let _ = self.iface.routes_mut().add_default_ipv4_route(Ipv4Address::from(router)); }
            self.ip = ip;
            self.dns = if dns == [0; 4] { Vec::new() } else { vec![dns] };
            self.dns_cache.clear();
            put!(prefix, len as u32);
            put!(router, router);
            self.tell_dns();
            put!(server, [0; 4]);
            put!(lease, ipc::NO_LEASE);
            fence(Ordering::SeqCst);
            put!(ip, ip);
            format!("ifconfig: eth0 static {}/{}, router {}, dns {}", ip_str(&ip), len, ip_str(&router), ip_str(&dns))
        };
        self.event(t.clone());
        t
    }

    fn tcp_exchange(&mut self, dst: Addr, dport: u16, req: &[u8], ms: u64) -> Result<(Vec<u8>, u64, u64), String> {
        let tun = self.via(&dst)?;
        let h = self.add(tun, tcp::Socket::new(tcp::SocketBuffer::new(vec![0u8; 65535]), tcp::SocketBuffer::new(vec![0u8; 16384])));
        let lp = self.port();
        let t0 = uptime_ms();
        let r = (|| {
            self.tcp(h).set_timeout(Some(Duration::from_millis(ms)));
            self.connect(h, (ip_of(&dst), dport), lp)?;
            self.until(ms, |n| { let s = n.tcp(h); if s.may_send() { Some(true) } else if !s.is_open() { Some(false) } else { None } })
                .filter(|ok| *ok).ok_or_else(|| format!("connection to {} refused or timed out", endpoint_str(&dst, dport)))?;
            let hs = uptime_ms() - t0;
            let mut sent = 0;
            let mut data = Vec::new();
            let done = self.until(ms, |n| {
                let s = n.tcp(h);
                if sent < req.len() && s.can_send() { sent += s.send_slice(&req[sent..]).unwrap_or(0); }
                while s.can_recv() {
                    let mut buf = [0u8; 4096];
                    match s.recv_slice(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(k) => { let keep = k.min(ipc::RESP_MAX - data.len()); data.extend_from_slice(&buf[..keep]); }
                    }
                }
                if (!s.may_recv() && sent == req.len()) || !s.is_open() { Some(()) } else { None }
            });
            if done.is_none() && data.is_empty() { return Err(format!("no answer from {} within {} ms", endpoint_str(&dst, dport), ms)); }
            Ok((data, hs, uptime_ms() - t0))
        })();
        self.tcp(h).close();
        // Let the FIN go out, then free the socket.
        let _ = self.until(200, |n| if n.tcp(h).is_open() { None } else { Some(()) });
        self.tcp(h).abort();
        self.poll();
        self.drop_sock(h);
        r
    }

    /// Multicast DNS questions (`ipc::SOCK_MDNS`): an ordinary port, so the answers come straight back to it.
    fn sock_mdns(&mut self) -> Result<u32, String> {
        if self.ip == [0; 4] { return Err(String::from("no network address yet")); }
        let lp = self.port();
        let mk = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 32], vec![0u8; 32768]);
        let mut s = udp::Socket::new(mk(), mk());
        s.bind(lp).map_err(|e| format!("bind: {:?}", e))?;
        // RFC 6762 §11: a hop limit of 255 shows the question comes from the same link.
        s.set_hop_limit(Some(255));
        let (id, h) = (self.new_id(), self.add(false, s));
        self.apps.push(AppSock { id, h, udp: Some((v4(mdns::GROUP), mdns::PORT)), any: false, other: None, listen: None, closing: None });
        Ok(id)
    }

    /// Opens a program's connection; TCP starts connecting and the state comes with each receive.
    fn sock_open(&mut self, proto: u64, dst: Addr, port: u16) -> Result<u32, String> {
        if self.apps.len() >= APP_SOCKS { return Err(String::from("too many connections")); }
        if proto == ipc::SOCK_MDNS { return self.sock_mdns(); }
        if port == 0 { return Err(String::from("bad address or port")); }
        let tun = self.via(&dst)?;
        let to = match as_v4(&dst) {
            Some(d) => {
                if d == [0; 4] || d[0] == 127 || d[0] >= 224 { return Err(String::from("bad address or port")); }
                if !tun && self.ip == [0; 4] { return Err(String::from("no network address yet")); }
                v4(d)
            }
            None => {
                // Not the unspecified address, loopback, multicast or an IPv4-compatible form.
                if dst[..15] == [0; 15] || dst[0] == 0xff { return Err(String::from("bad address or port")); }
                if !tun && self.usable6().next().is_none() && !ndp::is_link_local(&dst) { return Err(String::from("no IPv6 address yet")); }
                ip_of(&dst)
            }
        };
        let lp = self.port();
        let (h, udp) = match proto {
            ipc::SOCK_TCP => {
                let mut s = tcp::Socket::new(tcp::SocketBuffer::new(vec![0u8; 65535]), tcp::SocketBuffer::new(vec![0u8; 32768]));
                s.set_timeout(Some(Duration::from_millis(ipc::SOCK_CONNECT_MS)));
                let h = self.add(tun, s);
                if let Err(e) = self.connect(h, (to, port), lp) { self.drop_sock(h); return Err(e); }
                (h, None)
            }
            ipc::SOCK_UDP => {
                let mk = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 16], vec![0u8; 32768]);
                let mut s = udp::Socket::new(mk(), mk());
                s.bind(lp).map_err(|e| format!("bind: {:?}", e))?;
                (self.add(tun, s), Some((to, port)))
            }
            _ => return Err(String::from("unknown protocol")),
        };
        let id = self.next_sock;
        self.next_sock = self.next_sock.wrapping_add(1).max(1);
        self.apps.push(AppSock { id, h, udp, any: false, other: None, listen: None, closing: None });
        self.poll();
        Ok(id)
    }

    /// The local port of a UDP listener.
    fn port_of(&self, a: &AppSock) -> u16 {
        let set = match self.vpn.as_ref() { Some(v) if a.h.tun => &v.sockets, _ => &self.sockets };
        set.get::<udp::Socket>(a.h.h).endpoint().port
    }

    fn new_id(&mut self) -> u32 {
        let id = self.next_sock;
        self.next_sock = self.next_sock.wrapping_add(1).max(1);
        id
    }

    fn listener(&mut self, tun: bool, port: u16) -> Result<At, String> {
        let mut s = tcp::Socket::new(tcp::SocketBuffer::new(vec![0u8; 65535]), tcp::SocketBuffer::new(vec![0u8; 32768]));
        s.listen(port).map_err(|e| format!("listen: {:?}", e))?;
        Ok(self.add(tun, s))
    }
    /// A UDP listener's socket on one of the interfaces.
    fn udp_listener(&mut self, tun: bool, port: u16) -> Result<At, String> {
        let mk = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 16], vec![0u8; 32768]);
        let mut s = udp::Socket::new(mk(), mk());
        s.bind(port).map_err(|e| format!("bind: {:?}", e))?;
        Ok(self.add(tun, s))
    }
    /// `LISTEN_BACKLOG` waiting sockets on one of the interfaces.
    fn backlog(&mut self, tun: bool, port: u16) -> Result<Vec<At>, String> {
        let mut v = Vec::new();
        for _ in 0..ipc::LISTEN_BACKLOG {
            match self.listener(tun, port) { Ok(h) => v.push(h), Err(e) => { for h in v { self.drop_sock(h); } return Err(e); } }
        }
        Ok(v)
    }

    /// A program's listening socket on `port` (every address of this machine).
    fn sock_listen(&mut self, proto: u64, port: u16) -> Result<u32, String> {
        if self.apps.len() >= APP_SOCKS { return Err(String::from("too many connections")); }
        if port == 0 { return Err(String::from("bad port")); }
        let tcp_taken = self.serve.as_ref().is_some_and(|s| s.port == port) || self.apps.iter().any(|a| a.listen.as_ref().is_some_and(|l| l.0 == port));
        let udp_taken = self.apps.iter().any(|a| a.any && self.port_of(a) == port) || self.vpn.as_ref().is_some_and(|v| v.port == port);
        let (h, any, listen) = match proto {
            ipc::SOCK_TCP => {
                if tcp_taken { return Err(String::from("the port is in use")); }
                let mut backlog = self.backlog(false, port)?;
                if self.vpn.is_some() { backlog.extend(self.backlog(true, port)?); }
                (backlog[0], false, Some((port, backlog)))
            }
            ipc::SOCK_UDP => {
                if udp_taken { return Err(String::from("the port is in use")); }
                (self.udp_listener(false, port)?, true, None)
            }
            _ => return Err(String::from("unknown protocol")),
        };
        let id = self.new_id();
        let other = if any && self.vpn.is_some() { Some(self.udp_listener(true, port)?) } else { None };
        self.apps.push(AppSock { id, h, udp: None, any, other, listen, closing: None });
        self.poll();
        Ok(id)
    }

    /// A connection that reached a TCP listener: moved to a connection of its own, a new socket listening in
    /// its place. (state, new id, peer).
    fn sock_accept(&mut self, i: usize, room: bool) -> Result<(u64, u64, u64, Vec<u8>), String> {
        let Some((port, backlog)) = self.apps[i].listen.clone() else { return Err(String::from("not listening")) };
        // A handshake that failed leaves its socket closed: it listens again.
        for &h in &backlog {
            let s = self.tcp(h);
            if s.state() == tcp::State::Closed { let _ = s.listen(port); }
        }
        if !room || self.apps.len() >= APP_SOCKS { return Ok((ipc::SOCK_ST_LISTENING, 0, 0, Vec::new())); }
        let Some(k) = backlog.iter().position(|&h| !matches!(self.tcp(h).state(), tcp::State::Listen | tcp::State::SynReceived)) else {
            return Ok((ipc::SOCK_ST_LISTENING, 0, 0, Vec::new()));
        };
        let h = backlog[k];
        let peer = self.tcp(h).remote_endpoint();
        let fresh = self.listener(h.tun, port)?;
        let (peer_arg, peer_data) = peer.map_or((0, Vec::new()), |e| peer_words(e.addr, e.port));
        let l = self.apps[i].listen.as_mut().unwrap();
        l.1[k] = fresh;
        self.apps[i].h = l.1[0];
        let id = self.new_id();
        self.apps.push(AppSock { id, h, udp: None, any: false, other: None, listen: None, closing: None });
        self.poll();
        Ok((ipc::SOCK_ST_ACCEPTED, id as u64, peer_arg, peer_data))
    }

    /// `ipc::READY_*` for one connection, taking nothing from it.
    fn sock_ready(&mut self, id: u32) -> u8 {
        let Ok(i) = self.app(id) else { return ipc::READY_GONE };
        if let Some((_, backlog)) = self.apps[i].listen.clone() {
            let taken = backlog.iter().any(|&h| !matches!(self.tcp(h).state(), tcp::State::Listen | tcp::State::SynReceived | tcp::State::Closed));
            return if taken { ipc::READY_READ } else { 0 };
        }
        let h = self.apps[i].h;
        if self.apps[i].udp.is_some() || self.apps[i].any {
            let more = self.apps[i].other.is_some_and(|o| self.udp(o).can_recv());
            let s = self.udp(h);
            return (if more || s.can_recv() { ipc::READY_READ } else { 0 }) | (if s.can_send() { ipc::READY_WRITE } else { 0 });
        }
        let s = self.tcp(h);
        let opening = matches!(s.state(), tcp::State::SynSent | tcp::State::SynReceived);
        // Data, or the end (the peer finished, or the connection failed): a receive reports either.
        let read = s.can_recv() || (!opening && !s.may_recv());
        (if read { ipc::READY_READ } else { 0 }) | (if s.can_send() { ipc::READY_WRITE } else { 0 })
    }

    fn app(&self, id: u32) -> Result<usize, String> {
        self.apps.iter().position(|s| s.id == id && s.closing.is_none()).ok_or_else(|| String::from("no such connection"))
    }

    fn sock_send(&mut self, id: u32, data: &[u8]) -> Result<usize, String> {
        let i = self.app(id)?;
        let (h, udp) = (self.apps[i].h, self.apps[i].udp);
        if self.apps[i].listen.is_some() { return Err(String::from("a listening socket sends nothing")); }
        if self.apps[i].any && udp.is_none() { return Err(String::from("no datagram received yet")); }
        let n = match udp {
            Some(to) => {
                let s = self.udp(h);
                if !s.can_send() { 0 } else { s.send_slice(data, to).map_err(|e| format!("send: {:?}", e))?; data.len() }
            }
            None => {
                let s = self.tcp(h);
                if !s.is_open() { return Err(String::from("the connection is closed")); }
                if !s.may_send() && !matches!(s.state(), tcp::State::SynSent | tcp::State::SynReceived) { return Err(String::from("sending is finished")); }
                if s.can_send() { s.send_slice(data).unwrap_or(0) } else { 0 }
            }
        };
        self.poll();
        Ok(n)
    }

    /// (state, bytes, peer) for a receive; `room` says whether a listener's owner may take another connection.
    fn sock_recv(&mut self, id: u32, max: usize, room: bool) -> Result<(u64, Vec<u8>, u64, u64), String> {
        self.poll();
        let i = self.app(id)?;
        if self.apps[i].listen.is_some() { let (st, nid, peer, d) = self.sock_accept(i, room)?; return Ok((st, d, nid, peer)); }
        let (h, udp) = (self.apps[i].h, self.apps[i].udp);
        let max = max.min(ipc::RESP_MAX);
        if self.apps[i].any {
            // The other interface's socket first, so that neither waits while the other is busy.
            if let Some(o) = self.apps[i].other { if self.udp(o).can_recv() { (self.apps[i].h, self.apps[i].other) = (o, Some(h)); } }
            let h = self.apps[i].h;
            return match self.udp(h).recv() {
                Ok((b, m)) => {
                    // An IPv6 sender's address comes before the datagram (`ipc::PEER_V6`).
                    let (peer, mut data) = peer_words(m.endpoint.addr, m.endpoint.port);
                    data.extend_from_slice(&b[..b.len().min(max)]);
                    self.apps[i].udp = Some((m.endpoint.addr, m.endpoint.port));
                    Ok((ipc::SOCK_ST_OPEN, data, 0, peer))
                }
                Err(_) => Ok((ipc::SOCK_ST_OPEN, Vec::new(), 0, 0)),
            };
        }
        match udp {
            Some((addr, port)) => {
                let s = self.udp(h);
                // Only datagrams from the host and port the program named; a question to the mDNS group is
                // answered by each who has an answer.
                let group = addr == v4(mdns::GROUP);
                while let Ok((b, m)) = s.recv() {
                    if (group || m.endpoint.addr == addr) && m.endpoint.port == port { return Ok((ipc::SOCK_ST_OPEN, b[..b.len().min(max)].to_vec(), 0, 0)); }
                }
                Ok((ipc::SOCK_ST_OPEN, Vec::new(), 0, 0))
            }
            None => {
                let s = self.tcp(h);
                let mut data = Vec::new();
                while data.len() < max && s.can_recv() {
                    let mut buf = [0u8; 4096];
                    let want = (max - data.len()).min(buf.len());
                    match s.recv_slice(&mut buf[..want]) { Ok(0) | Err(_) => break, Ok(k) => data.extend_from_slice(&buf[..k]) }
                }
                let state = s.state();
                let st = if state == tcp::State::SynSent || state == tcp::State::SynReceived { ipc::SOCK_ST_OPENING }
                    else if s.may_recv() || s.can_recv() { ipc::SOCK_ST_OPEN }
                    else if matches!(state, tcp::State::CloseWait | tcp::State::LastAck | tcp::State::TimeWait | tcp::State::Closing) { ipc::SOCK_ST_EOF }
                    // Refused, reset or timed out.
                    else if state == tcp::State::Closed { ipc::SOCK_ST_CLOSED }
                    else { ipc::SOCK_ST_EOF };
                Ok((st, data, 0, 0))
            }
        }
    }

    fn sock_set(&mut self, id: u32, option: u64, value: u64) -> Result<(), String> {
        let a = &self.apps[self.app(id)?];
        if a.udp.is_some() || a.any || a.listen.is_some() { return Err(String::from("not a TCP connection")); }
        let s = { let h = a.h; self.tcp(h) };
        match option {
            // Before it is open there is nothing to finish, and smoltcp would drop the connection.
            ipc::SET_FINISH if matches!(s.state(), tcp::State::SynSent | tcp::State::SynReceived) => return Err(String::from("the connection is not open yet")),
            ipc::SET_FINISH => s.close(),
            ipc::SET_NODELAY => s.set_nagle_enabled(value == 0),
            ipc::SET_KEEPALIVE => s.set_keep_alive((value > 0).then(|| Duration::from_millis(value))),
            ipc::SET_TIMEOUT => s.set_timeout(Some(Duration::from_millis(value.max(1)))),
            _ => return Err(String::from("unknown option")),
        }
        self.poll();
        Ok(())
    }

    /// Closes a program's connection: TCP sends FIN and lingers briefly, UDP goes at once.
    fn sock_close(&mut self, id: u32) {
        let Some(i) = self.apps.iter().position(|s| s.id == id) else { return };
        let now = uptime_ms();
        if self.apps[i].listen.is_some() {
            let (_, backlog) = self.apps.remove(i).listen.unwrap();
            for &h in &backlog { self.tcp(h).abort(); }
            self.poll();
            for h in backlog { self.drop_sock(h); }
            return;
        }
        let h = self.apps[i].h;
        if self.apps[i].any || self.apps[i].udp.is_some() {
            let other = self.apps.remove(i).other;
            for h in core::iter::once(h).chain(other) { self.drop_sock(h); }
        } else {
            self.tcp(h).close();
            self.apps[i].closing = Some(now);
        }
        self.poll();
    }

    /// Frees closed program connections once their FIN exchange is done (or the linger time passed).
    fn sock_tidy(&mut self) {
        let now = uptime_ms();
        let mut i = 0;
        while i < self.apps.len() {
            let h = self.apps[i].h;
            if let Some(at) = self.apps[i].closing {
                let s = self.tcp(h);
                if !s.is_open() || now.saturating_sub(at) > ipc::SOCK_LINGER_MS {
                    s.abort();
                    self.apps.remove(i);
                    self.poll();
                    self.drop_sock(h);
                    continue;
                }
            }
            i += 1;
        }
    }

    // ------------------------------------------------------------ IPv6 (SLAAC; smoltcp does neighbour discovery)
    /// The addresses made from the routers' prefixes, then the DHCPv6 server's. The interface holds 8 addresses
    /// (IPv4's and the link-local one among them): with one from DHCPv6 the oldest temporary one gives way.
    fn all6(&self) -> Vec<Addr> {
        let mut all: Vec<Addr> = self.nets6.addrs().collect();
        if let Some(l) = self.dhcp6.lease() {
            if all.len() >= 2 * ndp::NETS_MAX + 2 { if let Some(old) = self.nets6.temporary().last() { all.retain(|a| *a != old); } }
            if !all.contains(&l.addr) { all.push(l.addr); }
        }
        all
    }
    /// Those that may be used, the one for new connections first.
    fn usable6(&self) -> impl Iterator<Item = Addr> + '_ { self.all6().into_iter().filter(|a| self.checks6.usable(a)) }
    /// How many bits of `a` its network has: machines of the same /64 are reached directly, unless the address is
    /// from DHCPv6 and no router said they are on the link.
    fn prefix6(&self, a: &Addr) -> u8 { if self.dhcp6.lease().is_some_and(|l| l.addr == *a) && !self.nets6.on_link(a) { 128 } else { 64 } }

    /// Gives the interface the addresses in use, if they changed.
    fn v6_addrs(&mut self) {
        // smoltcp takes the first of equally good addresses for a new connection: the newest temporary one.
        let six: Vec<(Addr, u8)> = self.usable6().chain([self.ll6]).map(|a| (a, self.prefix6(&a))).collect();
        if self.iface.ip_addrs().iter().filter_map(|c| match c.address() { IpAddress::Ipv6(a) => Some((a.octets(), c.prefix_len())), _ => None }).eq(six.iter().copied()) { return; }
        self.iface.update_ip_addrs(|a| {
            a.retain(|c| matches!(c, IpCidr::Ipv4(_)));
            for (x, n) in six { let _ = a.push(IpCidr::new(IpAddress::Ipv6(Ipv6Address::from(x)), n)); }
        });
    }

    /// Router solicitations until a router answers (three, four seconds apart), the last advertisement seen, and
    /// the end of the address's valid lifetime.
    fn v6_step(&mut self) {
        let t = uptime_ms();
        for f in core::mem::take(&mut self.rings.ra) {
            let Some(a) = ndp::parse_advert(&f) else { continue };
            if !self.ra_seen || (a.lifetime_s > 0 && !self.nets6.routers().any(|r| r == a.router)) {
                self.event(format!("ipv6: router {} advertised (lifetime {} s)", addr_str(&a.router), a.lifetime_s));
            }
            self.ra_seen = true;
            self.nets6.note(&a, self.mac, t);
            // A router that offers more than another did is followed; one that offers less ends nothing.
            let want = if a.managed { dhcp6::Want::Address } else if a.other { dhcp6::Want::Info } else { dhcp6::Want::Nothing };
            if a.lifetime_s > 0 && want as u8 > self.want6 as u8 {
                self.want6 = want;
                self.event(format!("ipv6: router {} says {} from a DHCPv6 server", addr_str(&a.router), if a.managed { "addresses come" } else { "DNS servers come" }));
            }
            if ndp::note_dns(&mut self.dns6, &a, t) { self.dns6_changed(); }
        }
        if !self.ra_seen && self.rs_sent < 3 && t >= self.rs_at + 4000 {
            let f = ndp::router_solicitation(self.mac, &self.ll6);
            self.rings.send_link(&f);
            self.rs_sent += 1;
            self.rs_at = t;
        }
        if ndp::note_dns(&mut self.dns6, &ndp::Advert::default(), t) { self.dns6_changed(); }
        // After three that others had, none is made until the next network (RFC 8981 3.4).
        let ended = self.nets6.step(t, self.checks6.taken() < 3, || { let mut r = [0u8; 16]; random(&mut r).ok().map(|_| r) });
        for a in ended { self.event(format!("ipv6: address {} expired", addr_str(&a))); }
        if self.router6 != self.nets6.router() {
            let old = core::mem::replace(&mut self.router6, self.nets6.router());
            match self.router6 {
                Some(r) => {
                    let _ = self.iface.routes_mut().add_default_ipv6_route(Ipv6Address::from(r));
                    if let Some(o) = old { self.event(format!("ipv6: router {} is gone; {} is used now", addr_str(&o), addr_str(&r))); }
                }
                None => { self.iface.routes_mut().remove_default_ipv6_route(); self.event(String::from("ipv6: no router any more")); }
            }
        }
        self.dhcp6_step(t);
        // Each address is used once no other machine on the link says it has it.
        let all = self.all6();
        for a in self.checks6.want(&all, t) { let f = ndp::probe(self.mac, &a); self.rings.send_link(&f); }
        for f in core::mem::take(&mut self.rings.claims) {
            if let Some(ndp::Checked::Taken(a)) = ndp::claimed(&f, self.mac).and_then(|a| self.checks6.claim(&a)) {
                self.nets6.drop(&a);
                self.dhcp6.taken(&a, t);
                self.event(format!("ipv6: another machine has the address {}; it is not used here", addr_str(&a)));
            }
        }
        while let Some(ndp::Checked::Free(a)) = self.checks6.free(t) {
            if self.nets6.lasting().any(|x| x == a) { self.event(format!("ipv6: address {}/64 from the router's prefix", addr_str(&a))); }
            else if self.dhcp6.lease().is_some_and(|l| l.addr == a) { self.event(format!("ipv6: address {}/{} from the DHCPv6 server", addr_str(&a), self.prefix6(&a))); }
            else { self.event(format!("ipv6: connections from here use the temporary address {}", addr_str(&a))); }
        }
        self.v6_addrs();
    }

    /// The computer's name for others on the link (`ipc::OP_NAME`): empty for none.
    fn name_said(&mut self, name: &str) {
        self.rings.names = (!name.is_empty()).then(VecDeque::new);
        // A goodbye goes out before the name is gone.
        self.host.set(name, self.host.addrs().to_vec().as_slice(), uptime_ms());
        self.name_step();
        if self.told.first().map_or("", |o| core::str::from_utf8(o.data).unwrap_or("")) == name { return; }
        // Kept for as long as netd runs: a name is changed a few times at most.
        self.told = if name.is_empty() { &[] } else {
            let data: &'static [u8] = Vec::leak(name.as_bytes().to_vec());
            Vec::leak(vec![DhcpOption { kind: 12, data }])
        };
        let Some(h) = self.dhcp else { return };
        // With a lease already the server hears of a name only by a new request for it (the address stays meanwhile); that
        // there is none any more it hears when the lease is renewed.
        if self.ip == [0; 4] || name.is_empty() { self.sockets.get_mut::<dhcpv4::Socket>(h).set_outgoing_options(self.told); return; }
        self.sockets.remove(h);
        self.dhcp = Some(self.sockets.add(dhcp_client(self.told)));
        self.dhcp_again = true;
    }

    /// This computer's name on the link: what others ask and say about names, and what it says itself.
    fn name_step(&mut self) {
        if self.rings.names.is_none() && self.host.wake().is_none() && get!(name)[0] == 0 { return; }
        let t = uptime_ms();
        // The addresses others are told: those that last (the temporary ones are made so that nobody knows them).
        let four = (self.ip != [0; 4]).then(|| netproto::filter::v4(self.ip));
        let six: Vec<Addr> = self.nets6.lasting().chain(self.dhcp6.lease().map(|l| l.addr)).filter(|a| self.checks6.usable(a)).collect();
        let addrs: Vec<Addr> = four.into_iter().chain(six).collect();
        if self.host.addrs() != &addrs[..addrs.len().min(mdns::MAX_ADDRS)] { self.host.set(&self.host.asked(), &addrs, t); }
        self.name_send(None);
        while let Some(f) = self.rings.names.as_mut().and_then(|q| q.pop_front()) {
            let Some((mac, from, port, p)) = mdns::heard(&f, self.mac) else { continue };
            // From this link only: the port is open to every sender the firewall lets in.
            let near = match as_v4(&from) {
                Some(a) => self.iface.ip_addrs().iter().any(|c| matches!(c, IpCidr::Ipv4(c) if c.contains_addr(&Ipv4Address::from(a)))),
                None => ndp::is_link_local(&from),
            };
            if !near { continue; }
            self.host.take(p, from, port, t);
            self.name_send(Some((mac, from)));
        }
        while let Some(e) = self.host.event() {
            self.event(match e {
                mdns::Event::Named(n) => format!("mdns: others on the network find this computer as {}", n),
                mdns::Event::Taken(n) => format!("mdns: another machine is {} already", n),
            });
        }
        let mut b = [0u8; ipc::NAME_BYTES];
        if self.host.known() { let n = self.host.name(); let n = n.as_bytes(); let k = n.len().min(b.len()); b[..k].copy_from_slice(&n[..k]); }
        if get!(name) != b { put!(name, b); ring_kernel(); }
    }

    /// Sends what the name's keeper has to say: to all on the link, over IPv4 and IPv6, or to `asker` alone.
    fn name_send(&mut self, asker: Option<([u8; 6], Addr)>) {
        while let Some(o) = self.host.next(uptime_ms()) {
            let four = (self.ip != [0; 4]).then(|| netproto::filter::v4(self.ip));
            match o.to {
                Some((a, port)) => {
                    let Some((mac, _)) = asker.filter(|x| x.1 == a) else { continue };
                    let Some(src) = (if as_v4(&a).is_some() { four } else { Some(self.ll6) }) else { continue };
                    self.rings.send_link(&mdns::frame(self.mac, src, Some((mac, a, port)), &o.packet));
                }
                None => for src in four.into_iter().chain([self.ll6]) { self.rings.send_link(&mdns::frame(self.mac, src, None, &o.packet)); },
            }
        }
    }

    /// Asks the DHCPv6 servers of the link what the routers said they give out, and takes their answers.
    fn dhcp6_step(&mut self, t: u64) {
        let mut events = Vec::new();
        if let Some(h) = self.dhcp6_sock {
            let s = self.sockets.get_mut::<udp::Socket>(h);
            // Answers come to the link-local address, from the server's or a relay's port.
            while let Ok((b, m)) = s.recv() { if m.endpoint.port == dhcp6::SERVER_PORT { events.extend(self.dhcp6.input(b, t)); } }
        }
        let (send, event) = self.dhcp6.step(self.want6, t, || { let mut r = [0u8; 4]; random(&mut r).ok().map(|_| r) });
        events.extend(event);
        if let Some(m) = send { self.dhcp6_send(&m); }
        for e in events {
            match e {
                // It is checked against the other machines first, and reported when it is in use.
                dhcp6::Event::Bound(_) => {}
                dhcp6::Event::Renewed(l) => self.event(format!("dhcp6: {} renewed", addr_str(&l.addr))),
                dhcp6::Event::Lost(a) => self.event(format!("dhcp6: {} is no longer ours", addr_str(&a))),
                dhcp6::Event::Dns => {
                    let l = self.dhcp6.dns().iter().map(addr_str).collect::<Vec<_>>().join(", ");
                    self.event(format!("dhcp6: DNS servers: {}", if l.is_empty() { "none" } else { l.as_str() }));
                }
            }
        }
    }

    fn dhcp6_send(&mut self, m: &[u8]) {
        let link = IpAddress::Ipv6(Ipv6Address::from(self.ll6));
        let h = match self.dhcp6_sock {
            Some(h) => h,
            None => {
                let mk = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 4], vec![0u8; 4096]);
                let mut s = udp::Socket::new(mk(), mk());
                let _ = s.bind(dhcp6::CLIENT_PORT);
                *self.dhcp6_sock.insert(self.sockets.add(s))
            }
        };
        let mut to = udp::UdpMetadata::from((IpAddress::Ipv6(Ipv6Address::from(dhcp6::GROUP)), dhcp6::SERVER_PORT));
        to.local_address = Some(link);
        let _ = self.sockets.get_mut::<udp::Socket>(h).send_slice(m, to);
    }

    /// Before the machine leaves the network: gives the DHCPv6 server its address back.
    fn give_back(&mut self) -> bool {
        let Some(a) = self.dhcp6.lease().map(|l| l.addr) else { return false };
        let mut r = [0u8; 4];
        if random(&mut r).is_err() { return false; }
        let Some(m) = self.dhcp6.release(uptime_ms(), r) else { return false };
        // The address is no longer used by the time the message goes out.
        self.v6_addrs();
        self.dhcp6_send(&m);
        self.event(format!("dhcp6: {} given back", addr_str(&a)));
        self.drained();
        true
    }

    /// Waits a moment until the kernel has taken the frames and lines netd has for it.
    fn drained(&mut self) {
        self.until(100, |n| { n.publish(); (get!(tx_rd) == get!(tx_wr) && get!(log_rd) == get!(log_wr)).then_some(()) });
    }

    /// init stops netd (the machine turns off, or a restart of the service): it takes leave of the networks first.
    fn leave(&mut self) {
        let bye = self.host.leave();
        if let Some(o) = bye { for src in (self.ip != [0; 4]).then(|| netproto::filter::v4(self.ip)).into_iter().chain([self.ll6]) { self.rings.send_link(&mdns::frame(self.mac, src, None, &o.packet)); } }
        self.give_back();
        let _ = self.wifi_request(ipc::WIFI_LEAVE, &[]);
        self.drained();
    }

    fn dns6_changed(&mut self) {
        let l = self.dns6.iter().map(|d| addr_str(&d.0)).collect::<Vec<_>>().join(", ");
        self.event(format!("ipv6: DNS servers from the router: {}", if l.is_empty() { "none" } else { l.as_str() }));
    }

    /// The IPv6 state for `net` (`ipc::OP_V6`).
    fn v6_text(&self) -> Vec<u8> {
        let list = |l: Vec<Addr>| l.iter().map(addr_str).collect::<Vec<_>>().join(", ");
        let mut t = format!("{}\n", addr_str(&self.ll6));
        t.push_str(&format!("{}\n", list(self.nets6.lasting().filter(|a| self.checks6.usable(a)).collect())));
        t.push_str(&format!("{}\n", self.router6.map(|r| addr_str(&r)).unwrap_or_default()));
        t.push_str(&format!("{}\n", list(self.nets6.temporary().filter(|a| self.checks6.usable(a)).collect())));
        t.push_str(&format!("{}\n", self.resolvers().iter().filter(|r| as_v4(&r.0).is_none()).map(|r| addr_str(&r.0)).collect::<Vec<_>>().join(", ")));
        t.push_str(&format!("{}\n", self.dns_from.map(|a| addr_str(&a)).unwrap_or_default()));
        t.push_str(&format!("{}\n", self.dhcp6.lease().filter(|l| self.checks6.usable(&l.addr)).map(|l| format!("{}/{}", addr_str(&l.addr), self.prefix6(&l.addr))).unwrap_or_default()));
        t.into_bytes()
    }

    fn ping6(&mut self, dst: [u8; 16], seq: u16, tun: bool, ms: u64) -> Option<u64> {
        let src = if tun { self.vpn.as_ref()?.conf.addresses.iter().map(|a| a.0).find(|a| !wgproto::is_v4(a))? } else if ndp::is_link_local(&dst) { self.ll6 } else {
            // The address in the destination's own network, else the first.
            self.usable6().find(|a| a[..8] == dst[..8]).or_else(|| self.usable6().next())?
        };
        let (s6, d6) = (Ipv6Address::from(src), Ipv6Address::from(dst));
        let mk = || icmp::PacketBuffer::new(vec![icmp::PacketMetadata::EMPTY; 4], vec![0u8; 1024]);
        let h = self.add(tun, icmp::Socket::new(mk(), mk()));
        let ident = 0x4156;
        let caps = ChecksumCapabilities::default();
        let t0 = uptime_ms();
        let ok = (|| {
            let s = self.set(tun).get_mut::<icmp::Socket>(h.h);
            s.bind(icmp::Endpoint::Ident(ident)).ok()?;
            let payload = b"AuroraOS ping6 (smoltcp icmp)";
            let repr = Icmpv6Repr::EchoRequest { ident, seq_no: seq, data: payload };
            let mut buf = vec![0u8; repr.buffer_len()];
            repr.emit(&s6, &d6, &mut Icmpv6Packet::new_unchecked(&mut buf[..]), &caps);
            s.send_slice(&buf, IpAddress::Ipv6(d6)).ok()?;
            self.until(ms, |n| {
                let s = n.set(tun).get_mut::<icmp::Socket>(h.h);
                let (b, from) = s.recv().ok()?;
                if from != IpAddress::Ipv6(d6) { return None; }
                let p = Icmpv6Packet::new_checked(b).ok()?;
                match Icmpv6Repr::parse(&d6, &s6, &p, &caps).ok()? { Icmpv6Repr::EchoReply { seq_no, .. } if seq_no == seq => Some(()), _ => None }
            })
        })();
        self.drop_sock(h);
        ok.map(|_| uptime_ms() - t0)
    }

    fn ping(&mut self, dst: [u8; 4], seq: u16, tun: bool, ms: u64) -> Option<u64> {
        let mk = || icmp::PacketBuffer::new(vec![icmp::PacketMetadata::EMPTY; 4], vec![0u8; 1024]);
        let h = self.add(tun, icmp::Socket::new(mk(), mk()));
        let ident = 0x4155;
        let caps = ChecksumCapabilities::default();
        let t0 = uptime_ms();
        let ok = (|| {
            let s = self.set(tun).get_mut::<icmp::Socket>(h.h);
            s.bind(icmp::Endpoint::Ident(ident)).ok()?;
            let payload = b"AuroraOS ping (smoltcp icmp)";
            let repr = Icmpv4Repr::EchoRequest { ident, seq_no: seq, data: payload };
            let mut buf = vec![0u8; repr.buffer_len()];
            repr.emit(&mut Icmpv4Packet::new_unchecked(&mut buf[..]), &caps);
            s.send_slice(&buf, v4(dst)).ok()?;
            self.until(ms, |n| {
                let s = n.set(tun).get_mut::<icmp::Socket>(h.h);
                let (b, from) = s.recv().ok()?;
                if from != v4(dst) { return None; }
                let p = Icmpv4Packet::new_checked(b).ok()?;
                match Icmpv4Repr::parse(&p, &caps).ok()? { Icmpv4Repr::EchoReply { seq_no, .. } if seq_no == seq => Some(()), _ => None }
            })
        })();
        self.drop_sock(h);
        ok.map(|_| uptime_ms() - t0)
    }

    // ------------------------------------------------------------ HTTP server
    fn start_server(&mut self, port: u16) -> Result<(), String> {
        if port == 0 { return Err(String::from("bad port")); }
        if self.apps.iter().any(|a| a.listen.as_ref().is_some_and(|l| l.0 == port)) { return Err(String::from("a program listens on that port")); }
        self.stop_server();
        let mut conns: Vec<Conn> = Vec::new();
        // Connections it can hold at once: six from the network, and two through the VPN while that is up.
        let tunnel = if self.vpn.is_some() { SERVE_TUN } else { 0 };
        for k in 0..6 + tunnel {
            match self.serve_conn(k >= 6, port) {
                Ok(c) => conns.push(c),
                Err(e) => { for c in conns { self.drop_sock(c.h); } return Err(e); }
            }
        }
        self.serve = Some(Server { port, conns, hits: 0 });
        put!(serve_hits, 0);
        put!(serve_port, port as u32);
        Ok(())
    }

    fn serve_conn(&mut self, tun: bool, port: u16) -> Result<Conn, String> {
        let mut s = tcp::Socket::new(tcp::SocketBuffer::new(vec![0u8; 8192]), tcp::SocketBuffer::new(vec![0u8; 65535]));
        s.listen(port).map_err(|e| format!("listen: {:?}", e))?;
        Ok(Conn { h: self.add(tun, s), req: Vec::new(), out: Vec::new(), sent: 0, closing: false, peer: String::new(), waiting: None })
    }

    fn stop_server(&mut self) {
        if let Some(s) = self.serve.take() {
            for c in &s.conns { self.tcp(c.h).abort(); }
            self.poll();
            for c in s.conns { self.drop_sock(c.h); }
        }
        put!(serve_port, 0);
    }

    /// Asks the kernel for the file at `path` (one request at a time); the answer arrives in the fetch buffer.
    fn ask_file(&mut self, path: &str) -> Option<u32> {
        if get!(fetch_ack) != self.fetch_seq { return None; }
        let mut p = [0u8; ipc::PATH_MAX];
        let b = path.as_bytes();
        let n = b.len().min(ipc::PATH_MAX);
        p[..n].copy_from_slice(&b[..n]);
        put!(fetch_path, p);
        put!(fetch_len, n as u32);
        self.fetch_seq = self.fetch_seq.wrapping_add(1);
        fence(Ordering::SeqCst);
        put!(fetch_seq, self.fetch_seq);
        ring_kernel();
        Some(self.fetch_seq)
    }

    /// The kernel's answer to fetch `seq`, once it is there: status, content type, body.
    fn file_answer(&self, seq: u32) -> Option<(u16, String, Vec<u8>)> {
        if get!(fetch_ack) != seq { return None; }
        fence(Ordering::SeqCst);
        let status = get!(fetch_status).min(999) as u16;
        let len = (get!(fetch_body) as usize).min(ipc::FETCH_MAX);
        let ct = get!(fetch_ctype);
        let cl = ct.iter().position(|&c| c == 0).unwrap_or(ct.len());
        // A content type is a header value: printable ASCII only, so the kernel cannot split the header.
        let ctype: String = ct[..cl].iter().filter(|c| (0x20..0x7F).contains(*c)).map(|&c| c as char).collect();
        let body = unsafe { core::slice::from_raw_parts(self.fetch_base, len) }.to_vec();
        Some((status, ctype, body))
    }

    fn serve_step(&mut self) {
        let Some(mut srv) = self.serve.take() else { return };
        for i in 0..srv.conns.len() {
            let h = srv.conns[i].h;
            {
                let c = &mut srv.conns[i];
                let s = self.tcp(h);
                if s.state() == tcp::State::TimeWait { s.abort(); }
                if !s.is_open() && c.waiting.is_none() {
                    let _ = s.listen(srv.port);
                    c.req.clear(); c.out.clear(); c.sent = 0; c.closing = false; c.peer.clear();
                    continue;
                }
                if c.peer.is_empty() { if let Some(ep) = s.remote_endpoint() { c.peer = format!("{}", ep); } }
                while c.out.is_empty() && c.waiting.is_none() && s.can_recv() {
                    let mut buf = [0u8; 2048];
                    match s.recv_slice(&mut buf) { Ok(0) | Err(_) => break, Ok(k) => c.req.extend_from_slice(&buf[..k]) }
                }
            }
            // A file the kernel is reading for this connection.
            if let Some((method, path, seq)) = srv.conns[i].waiting.clone() {
                let Some((status, ctype, body)) = self.file_answer(seq) else { continue };
                srv.conns[i].waiting = None;
                self.answer(&mut srv, i, &method, &path, status, &ctype, body);
            } else if srv.conns[i].out.is_empty() && !srv.conns[i].closing {
                let c = &srv.conns[i];
                let complete = c.req.windows(4).any(|w| w == b"\r\n\r\n");
                if complete || c.req.len() > 8192 {
                    let text = String::from_utf8_lossy(&c.req).into_owned();
                    let line = text.lines().next().unwrap_or("");
                    let mut it = line.split(' ');
                    let (method, path) = (String::from(it.next().unwrap_or("")), String::from(it.next().unwrap_or("/")));
                    const TXT: &str = "text/plain; charset=utf-8";
                    if c.req.len() > 8192 { self.answer(&mut srv, i, &method, &path, 431, TXT, b"request too large\n".to_vec()); }
                    else if method != "GET" && method != "HEAD" { self.answer(&mut srv, i, &method, &path, 405, TXT, b"only GET and HEAD\n".to_vec()); }
                    else if let Some(seq) = self.ask_file(&path) { srv.conns[i].waiting = Some((method, path, seq)); }
                } else if self.tcp(h).state() == tcp::State::CloseWait {
                    self.tcp(h).close(); // peer went away without a request
                    srv.conns[i].closing = true;
                }
            }
            let c = &mut srv.conns[i];
            let s = self.tcp(h);
            if !c.out.is_empty() && c.sent < c.out.len() && s.can_send() {
                c.sent += s.send_slice(&c.out[c.sent..]).unwrap_or(0);
                if c.sent == c.out.len() { s.close(); c.closing = true; }
            }
        }
        put!(serve_hits, srv.hits);
        self.serve = Some(srv);
    }

    #[allow(clippy::too_many_arguments)]
    fn answer(&mut self, srv: &mut Server, i: usize, method: &str, path: &str, status: u16, ctype: &str, body: Vec<u8>) {
        let reason = match status { 200 => "OK", 403 => "Forbidden", 404 => "Not Found", 405 => "Method Not Allowed", 413 => "Content Too Large", 431 => "Request Header Fields Too Large", _ => "Error" };
        let c = &mut srv.conns[i];
        c.out = format!("HTTP/1.0 {} {}\r\nServer: AuroraOS/0.9 (smoltcp)\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", status, reason, ctype, body.len()).into_bytes();
        if method != "HEAD" { c.out.extend_from_slice(&body); }
        srv.hits += 1;
        // The path is the visitor's: only printable characters reach the log, and not too many.
        let shown: String = path.chars().filter(|ch| !ch.is_control()).take(200).collect();
        let m: String = method.chars().filter(|ch| ch.is_ascii_alphabetic()).take(16).collect();
        let l = format!("http: {} {} {} -> {} ({} bytes)", c.peer, m, shown, status, body.len());
        self.lines.push_back((ipc::LOG_HTTP, l));
    }

    fn publish(&mut self) {
        put!(dns_hits, self.dns_hits);
        put!(dns_misses, self.dns_misses);
        while self.lines.len() > 64 { self.lines.pop_front(); }
        let base = get!(log_addr) as *mut u8;
        while !self.lines.is_empty() && get!(log_wr).wrapping_sub(get!(log_rd)) < ipc::LOG_SLOTS as u32 {
            let (kind, l) = self.lines.pop_front().unwrap();
            let k = get!(log_wr);
            let mut slot = [0u8; ipc::LOG_BYTES];
            slot[0] = kind;
            let b = l.as_bytes();
            let n = b.len().min(ipc::LOG_BYTES - 1);
            slot[1..1 + n].copy_from_slice(&b[..n]);
            unsafe { core::ptr::copy_nonoverlapping(slot.as_ptr(), base.add((k as usize % ipc::LOG_SLOTS) * ipc::LOG_BYTES), ipc::LOG_BYTES) };
            fence(Ordering::SeqCst);
            put!(log_wr, k.wrapping_add(1));
        }
    }

    /// Carries out the kernel's request, if there is a new one.
    fn request(&mut self, done: &mut u32, req: *const u8, resp: *mut u8) {
        let seq = get!(req_seq);
        if seq == *done { return; }
        fence(Ordering::SeqCst);
        let (op, a, b, c) = (get!(req_op), get!(req_a), get!(req_b), get!(req_c));
        let len = (get!(req_len) as usize).min(ipc::REQ_MAX);
        let mut payload = unsafe { core::slice::from_raw_parts(req, len) }.to_vec();
        // A join's passphrase: not left in the shared buffer.
        if op == ipc::OP_WIFI { unsafe { core::ptr::write_bytes(req as *mut u8, 0, len) } }
        let ms = c.clamp(1, 30_000);
        let r: Result<(u64, u64, u64, Vec<u8>), String> = match op {
            ipc::OP_RESOLVE => match core::str::from_utf8(&payload) {
                Err(_) => Err(String::from("bad name")),
                Ok(name) => {
                    let six = a & 1 != 0;
                    self.resolve(name, six).map(|(addrs, ms, left)| (ms, left.map_or(0, |l| l + 1), 0,
                        if six { addrs.concat() } else { addrs.iter().filter_map(as_v4).collect::<Vec<_>>().concat() }))
                }
            },
            ipc::OP_DNS_SERVER => {
                let (addr, port) = (<Addr>::try_from(&payload[..]).unwrap_or_else(|_| netproto::filter::v4(ipc::arg_addr(a))), b as u16);
                self.dns_manual = (as_v4(&addr) != Some([0; 4])).then_some((addr, if port == 0 { netproto::dns::PORT } else { port }));
                self.dns_cache.clear();
                self.tell_dns();
                let t = match self.dns_manual {
                    Some((d, p)) => format!("dns: the admin's resolver {} in place of DHCP's", endpoint_str(&d, p)),
                    None => format!("dns: back to DHCP's resolvers ({})", self.resolvers().iter().map(|r| addr_str(&r.0)).collect::<Vec<_>>().join(", ")),
                };
                self.event(t.clone());
                Ok((0, 0, 0, t.into_bytes()))
            },
            ipc::OP_NAME => { let name = if a & 1 != 0 { String::from_utf8(payload.clone()).unwrap_or_default() } else { String::new() }; self.name_said(&name); Ok((0, 0, 0, Vec::new())) }
            ipc::OP_IFCONFIG => Ok((0, 0, 0, self.ifconfig(a, b, c).into_bytes())),
            ipc::OP_UDP => self.udp_ask(netproto::filter::v4(ipc::arg_addr(a)), b as u16, &payload, ms).map(|d| (0, 0, 0, d)),
            ipc::OP_TCP => self.tcp_exchange(netproto::filter::v4(ipc::arg_addr(a)), b as u16, &payload, ms).map(|(d, hs, total)| (hs, total, 0, d)),
            ipc::OP_PING => { let dst = ipc::arg_addr(a); self.via(&netproto::filter::v4(dst)).and_then(|tun| self.ping(dst, b as u16, tun, 1000).map(|ms| (ms, 0, 0, Vec::new())).ok_or_else(|| String::from("no reply"))) }
            ipc::OP_PING6 => match <[u8; 16]>::try_from(&payload[..payload.len().min(16)]) {
                Err(_) => Err(String::from("bad address")),
                Ok(dst) => self.via(&dst).and_then(|tun| self.ping6(dst, b as u16, tun, 1000).map(|ms| (ms, 0, 0, Vec::new()))
                    .ok_or_else(|| String::from(if !tun && self.usable6().next().is_none() && !ndp::is_link_local(&dst) { "no IPv6 address yet" } else { "no reply" }))),
            },
            ipc::OP_V6 => Ok((self.usable6().next().is_some() as u64, 0, 0, self.v6_text())),
            ipc::OP_SERVE => self.start_server(b as u16).map(|_| (0, 0, 0, Vec::new())),
            ipc::OP_UNSERVE => { self.stop_server(); Ok((0, 0, 0, Vec::new())) }
            ipc::OP_DNS_LIST => {
                let t = uptime_ms();
                let mut out = String::new();
                for e in self.dns_cache.iter().filter(|e| e.until > t) {
                    let a: Vec<String> = e.addrs.iter().map(addr_str).collect();
                    out.push_str(&format!("{}\t{}\t{}\t{}\n", e.name, a.join(","), (e.until - t) / 1000, if e.six { "AAAA" } else { "A" }));
                }
                Ok((self.dns_hits, self.dns_misses, 0, out.into_bytes()))
            }
            ipc::OP_DNS_FLUSH => { self.dns_cache.clear(); Ok((0, 0, 0, Vec::new())) }
            ipc::OP_VPN => self.vpn_request(a, b, &payload),
            ipc::OP_WIFI => { let r = self.wifi_request(a, &payload); payload.iter_mut().for_each(|b| *b = 0); r }
            ipc::OP_SOCK_OPEN => {
                // An IPv6 address comes as the payload, b = 0.
                let dst = match <[u8; 16]>::try_from(&payload[..]) { Ok(x) if b == 0 => x, _ => netproto::filter::v4(ipc::arg_addr(b)) };
                self.sock_open(a, dst, c as u16).map(|id| (id as u64, 0, 0, Vec::new()))
            }
            ipc::OP_SOCK_SEND => self.sock_send(a as u32, &payload).map(|n| (n as u64, 0, 0, Vec::new())),
            ipc::OP_SOCK_RECV => self.sock_recv(a as u32, b as usize, c != 0).map(|(st, d, nid, peer)| (st, nid, peer, d)),
            ipc::OP_SOCK_LISTEN => self.sock_listen(a, c as u16).map(|id| (id as u64, 0, 0, Vec::new())),
            ipc::OP_SOCK_SET => self.sock_set(a as u32, b, c).map(|_| (0, 0, 0, Vec::new())),
            ipc::OP_SOCK_CLOSE => { self.sock_close(a as u32); Ok((0, 0, 0, Vec::new())) }
            ipc::OP_SOCK_POLL => {
                self.poll();
                let ids: Vec<u32> = payload.chunks_exact(4).take(64).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
                Ok((0, 0, 0, ids.iter().map(|&id| self.sock_ready(id)).collect()))
            }
            _ => Err(String::from("unknown request")),
        };
        let (status, vals, data) = match r { Ok((x, y, z, d)) => (ipc::ST_OK, (x, y, z), d), Err(e) => (ipc::ST_ERR, (0, 0, 0), e.into_bytes()) };
        let n = data.len().min(ipc::RESP_MAX);
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), resp, n) };
        put!(resp_status, status);
        put!(resp_len, n as u32);
        put!(resp_a, vals.0);
        put!(resp_b, vals.1);
        put!(resp_c, vals.2);
        fence(Ordering::SeqCst);
        put!(resp_seq, seq);
        *done = seq;
        ring_kernel();
    }
}

// ---------------------------------------------------------------- the WireGuard tunnel
/// The tunnel's side of smoltcp: IP packets (no link layer) queued in both directions.
struct WgDev { rx: VecDeque<Vec<u8>>, tx: VecDeque<Vec<u8>>, mtu: usize }
struct WgRx(Vec<u8>);
struct WgTx<'a>(&'a mut VecDeque<Vec<u8>>);
impl phy::RxToken for WgRx { fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R { f(&self.0) } }
impl phy::TxToken for WgTx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R { let mut b = vec![0u8; len]; let r = f(&mut b); self.0.push_back(b); r }
}
impl phy::Device for WgDev {
    type RxToken<'b> = WgRx where Self: 'b;
    type TxToken<'b> = WgTx<'b> where Self: 'b;
    fn receive(&mut self, _: Instant) -> Option<(WgRx, WgTx<'_>)> { let p = self.rx.pop_front()?; Some((WgRx(p), WgTx(&mut self.tx))) }
    /// While the queue is full the sockets keep what they have.
    fn transmit(&mut self, _: Instant) -> Option<WgTx<'_>> { (self.tx.len() < TUN_QUEUE).then_some(WgTx(&mut self.tx)) }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ip;
        c.max_transmission_unit = self.mtu;
        c.max_burst_size = Some(BURST);
        c
    }
}

/// A WireGuard tunnel to one peer: its own smoltcp interface and sockets, and the UDP socket on the network that
/// carries it. Connections to the networks the peer may have (`AllowedIPs`) are made on the tunnel's interface.
struct Vpn {
    conf: wgproto::WgConf,
    tun: wgproto::Tunnel,
    /// The peer: the file's address, or what its name gave; None until it is known, and when a handshake was given
    /// up, as the name may lead elsewhere by then. `looking`: the name is being looked up, past the tunnel.
    endpoint: Option<IpAddress>, look_at: u64, gave_up: u64, looking: bool,
    /// Where the carrying socket is bound.
    port: u16,
    udp: SocketHandle,
    iface: Interface,
    dev: WgDev,
    sockets: SocketSet<'static>,
    sent: u64, received: u64, refused: u64, last_error: String,
    handshake_at: Option<u64>, said_up: bool,
}

impl Vpn {
    fn allows(&self, a: &Addr) -> bool { self.conf.allowed.iter().any(|n| wgproto::in_net(a, n)) }
    fn peer_str(&self) -> String {
        match &self.conf.endpoint { (wgproto::Host::Addr(a), p) => endpoint_str(a, *p), (wgproto::Host::Name(n), p) => format!("{}:{}", n, p) }
    }
}
fn nets_str(l: &[wgproto::Net]) -> String {
    l.iter().map(|(a, n)| format!("{}/{}", addr_str(a), if wgproto::is_v4(a) { n - 96 } else { *n })).collect::<Vec<_>>().join(", ")
}
/// How often a peer's name is looked up while there is no answer, and how long each look-up may take: requests of the
/// kernel wait meanwhile.
const LOOK_MS: u64 = 10_000;
const LOOK_BUDGET_MS: u64 = 1_500;

/// 32 bytes from the kernel's generator, for ephemeral keys.
fn fresh_keys() -> wgproto::Fresh {
    let mut b = [0u8; 36];
    let _ = random(&mut b);
    wgproto::Fresh { ephemeral: b[..32].try_into().unwrap(), index: u32::from_le_bytes(b[32..].try_into().unwrap()) }
}
/// Random bytes for a Wi-Fi join: the handshake's SNonce and, for SAE, 64 secret bytes.
fn fresh() -> wifiproto::sta::Fresh {
    let mut f = wifiproto::sta::Fresh { snonce: [0; 32], secret: [0; 64] };
    let _ = random(&mut f.snonce);
    let _ = random(&mut f.secret);
    f
}
/// The wall clock for handshake timestamps (TAI64N): Unix seconds and the milliseconds of uptime past them.
fn tai64n() -> (u64, u32) { let (ms, secs) = clock_page().unwrap_or((uptime_ms(), 0)); (secs, (ms % 1000) as u32 * 1_000_000) }

impl Net {
    fn vpn_request(&mut self, a: u64, b: u64, payload: &[u8]) -> Result<(u64, u64, u64, Vec<u8>), String> {
        match a {
            ipc::VPN_UP => {
                let text = core::str::from_utf8(payload).map_err(|_| String::from("the configuration is not text"))?;
                let conf = wgproto::parse_conf(text)?;
                let listen = conf.listen_port.unwrap_or(0);
                let line = self.vpn_up(conf)?;
                Ok((listen as u64, 0, 0, line.into_bytes()))
            }
            ipc::VPN_DOWN => { let was = self.vpn.is_some(); self.vpn_down(); Ok((was as u64, 0, 0, Vec::new())) }
            ipc::VPN_STATUS => {
                let Some(v) = self.vpn.as_ref() else { return Ok((0, 0, 0, b"vpn: down".to_vec())) };
                let t = uptime_ms();
                let session = match (v.tun.status(t), v.handshake_at) {
                    (Some((age, n)), _) => format!("session {} s old, {} message(s) sent on it", age / 1000, n),
                    (None, Some(h)) => format!("no session (last handshake {} s ago)", (t - h) / 1000),
                    (None, None) if v.endpoint.is_none() => String::from("looking up the peer's name"),
                    (None, None) => String::from("no handshake yet"),
                };
                let mut l = format!("vpn: up, address {}, peer {}, {}\nvpn: {} packet(s) sent, {} received, {} refused, {} handshake(s) started, {} answered\nvpn: carries {}",
                    nets_str(&v.conf.addresses), v.peer_str(), session, v.sent, v.received, v.refused, v.tun.handshakes, v.tun.answers, nets_str(&v.conf.allowed));
                if !v.conf.dns.is_empty() { l.push_str(&format!("\nvpn: names are looked up at {}", v.conf.dns.iter().map(addr_str).collect::<Vec<_>>().join(", "))); }
                if !v.last_error.is_empty() { l.push_str(&format!("\nvpn: last problem: {}", v.last_error)); }
                Ok((v.tun.established() as u64, 0, 0, l.into_bytes()))
            }
            ipc::VPN_PING => {
                if self.vpn.is_none() { return Err(String::from("the VPN is down")); }
                match <Addr>::try_from(payload) { Ok(six) => self.ping6(six, 1, true, 3000), Err(_) => self.ping(ipc::arg_addr(b), 1, true, 3000) }
                    .map(|ms| (ms, 0, 0, Vec::new())).ok_or_else(|| String::from("no reply through the tunnel"))
            }
            _ => Err(String::from("unknown VPN request")),
        }
    }

    /// Brings the tunnel up (in place of one that is up); the line that says so.
    fn vpn_up(&mut self, conf: wgproto::WgConf) -> Result<String, String> {
        if let Some(p) = conf.listen_port { if self.apps.iter().any(|a| a.any && self.port_of(a) == p) { return Err(String::from("a program listens on the VPN's port")); } }
        self.vpn_down();
        let port = conf.listen_port.unwrap_or_else(|| self.port());
        let mk = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; TUN_QUEUE], vec![0u8; 96 << 10]);
        let mut s = udp::Socket::new(mk(), mk());
        s.bind(port).map_err(|e| format!("bind: {:?}", e))?;
        let udp = self.sockets.add(s);
        // What the link's packets hold after IP (40 bytes for IPv6), UDP and WireGuard headers: less over the radio.
        let link = if self.rings.on_air() { ipc::FRAME_MAX - 14 - AIR_EXTRA } else { ipc::FRAME_MAX - 14 };
        let mtu = even((conf.mtu.unwrap_or(wgproto::MTU_MAX) as usize).min(link - 80));
        let mut dev = WgDev { rx: VecDeque::new(), tx: VecDeque::new(), mtu };
        let mut cfg = Config::new(HardwareAddress::Ip);
        cfg.random_seed = self.rng;
        let mut iface = Interface::new(cfg, &mut dev, now());
        for (a, n) in &conf.addresses {
            iface.update_ip_addrs(|x| { let _ = x.push(IpCidr::new(ip_of(a), if wgproto::is_v4(a) { n - 96 } else { *n })); });
            // Everything the interface sends goes to the tunnel; the allowed networks decide what may.
            match ip_of(a) {
                IpAddress::Ipv4(a) => { let _ = iface.routes_mut().add_default_ipv4_route(a); }
                IpAddress::Ipv6(a) => { let _ = iface.routes_mut().add_default_ipv6_route(a); }
            }
        }
        let tun = wgproto::Tunnel::new(wgproto::Config { private: conf.private, peer_public: conf.peer_public, psk: conf.psk, keepalive_s: conf.keepalive_s }, self.rng as u32);
        let endpoint = match &conf.endpoint.0 { wgproto::Host::Addr(a) => Some(ip_of(a)), wgproto::Host::Name(_) => None };
        let v = Vpn { conf, tun, endpoint, look_at: 0, gave_up: 0, looking: false, port, udp, iface, dev, sockets: SocketSet::new(Vec::new()), sent: 0, received: 0, refused: 0,
            last_error: String::new(), handshake_at: None, said_up: false };
        let line = format!("vpn: up, address {}, peer {}, {} allowed network(s), local UDP port {}", nets_str(&v.conf.addresses), v.peer_str(), v.conf.allowed.len(), port);
        self.vpn = Some(v);
        self.vpn_joined();
        self.event(line.clone());
        // Starts the handshake now rather than with the first packet.
        self.poll();
        Ok(line)
    }

    /// The tunnel has just come up: what listens on this machine listens there too, connections that went past it to
    /// its networks end, and names are asked anew.
    fn vpn_joined(&mut self) {
        for i in 0..self.apps.len() {
            let h = self.apps[i].h;
            if let Some(port) = self.apps[i].listen.as_ref().map(|l| l.0) {
                if let Ok(more) = self.backlog(true, port) { if let Some(l) = self.apps[i].listen.as_mut() { l.1.extend(more); } }
            } else if self.apps[i].any {
                let port = self.port_of(&self.apps[i]);
                self.apps[i].other = self.udp_listener(true, port).ok();
            } else {
                let far = match self.apps[i].udp { Some((a, _)) => Some(a), None => self.tcp(h).remote_endpoint().map(|e| e.addr) };
                let past = far.is_some_and(|a| !matches!(self.via(&match a { IpAddress::Ipv4(x) => netproto::filter::v4(x.octets()), IpAddress::Ipv6(x) => x.octets() }), Ok(false)));
                if past { if self.apps[i].udp.is_some() { self.udp(h).close(); } else { self.tcp(h).abort(); } }
            }
        }
        if let Some(mut s) = self.serve.take() {
            for _ in 0..SERVE_TUN { if let Ok(c) = self.serve_conn(true, s.port) { s.conns.push(c); } }
            self.serve = Some(s);
        }
        self.dns_cache.clear();
        self.tell_dns();
    }

    fn vpn_down(&mut self) {
        if self.vpn.is_none() { return; }
        // Programs' connections through the tunnel end with it: a closed socket on the network takes their place.
        for i in 0..self.apps.len() {
            let a = &mut self.apps[i];
            if let Some(l) = a.listen.as_mut() { l.1.retain(|h| !h.tun); a.h = l.1[0]; continue; }
            if a.any {
                let link = [Some(a.h), a.other.take()].into_iter().flatten().find(|h| !h.tun);
                // The last datagram's sender was in the tunnel: there is nobody to answer.
                if a.h.tun { a.udp = None; }
                if let Some(h) = link { a.h = h; }
                continue;
            }
            if !a.h.tun { continue; }
            let udp = a.udp.is_some();
            let h = if udp { let mk = || udp::PacketBuffer::new(vec![], vec![]); self.sockets.add(udp::Socket::new(mk(), mk())) }
                else { self.sockets.add(tcp::Socket::new(tcp::SocketBuffer::new(vec![]), tcp::SocketBuffer::new(vec![]))) };
            self.apps[i].h = At { tun: false, h };
        }
        if let Some(s) = self.serve.as_mut() { s.conns.retain(|c| !c.h.tun); }
        let Some(v) = self.vpn.take() else { return };
        self.sockets.remove(v.udp);
        self.rings.tun_in.clear();
        self.rings.tun_out.clear();
        self.dns_cache.clear();
        self.tell_dns();
        self.event(format!("vpn: down after {} packet(s) sent and {} received", v.sent, v.received));
    }

    /// Looks up the peer's name, where the file gives one: at the network's own resolvers and past the tunnel, which
    /// needs the answer.
    fn vpn_look(&mut self) {
        let t = uptime_ms();
        let any = self.ip != [0; 4] || self.usable6().next().is_some();
        let Some(v) = self.vpn.as_mut() else { return };
        let wgproto::Host::Name(name) = &v.conf.endpoint.0 else { return };
        if v.tun.gave_up != v.gave_up { (v.gave_up, v.endpoint) = (v.tun.gave_up, None); }
        if v.endpoint.is_some() || t < v.look_at || !any { return; }
        let name = name.clone();
        (v.look_at, v.looking) = (t + LOOK_MS, true);
        let four = self.resolve_in(&name, false, LOOK_BUDGET_MS);
        let got = match four { Err(_) if self.usable6().next().is_some() => self.resolve_in(&name, true, LOOK_BUDGET_MS), r => r };
        let Some(v) = self.vpn.as_mut() else { return };
        v.looking = false;
        match got.map(|r| r.0.first().copied()) {
            Ok(Some(a)) => { v.endpoint = Some(ip_of(&a)); let l = format!("vpn: {} is {}", name, addr_str(&a)); self.event(l); }
            Ok(None) => v.last_error = format!("{}: no address", name),
            Err(e) => v.last_error = e,
        }
    }

    /// Moves traffic between the tunnel's interface and the UDP socket, past the firewall both ways, and runs the
    /// protocol's timers.
    fn vpn_step(&mut self) {
        let ready = |ip: &IpAddress, n: &Net| match ip { IpAddress::Ipv4(_) => n.ip != [0; 4], IpAddress::Ipv6(_) => n.usable6().next().is_some() };
        let to = self.vpn.as_ref().and_then(|v| v.endpoint).filter(|ip| ready(ip, self));
        let Some(v) = self.vpn.as_mut() else { return };
        let t = uptime_ms();
        while v.dev.rx.len() < TUN_QUEUE { match self.rings.tun_in.pop_front() { Some(p) => v.dev.rx.push_back(p), None => break } }
        v.iface.poll(now(), &mut v.dev, &mut v.sockets);
        // What the tunnel's stack sends goes to the firewall first, and only to allowed networks.
        while self.rings.room() {
            let Some(p) = v.dev.tx.pop_front() else { break };
            if wgproto::packet(&p).is_some_and(|p| v.allows(&p.dst)) { self.rings.judge(&p, ipc::SLOT_TUN_OUT); } else { v.refused += 1; }
        }
        // Without the peer's address, or one of our own to send from, packets wait where they are.
        let Some(ep) = to else { return };
        let port = v.conf.endpoint.1;
        let mut out: Vec<Vec<u8>> = Vec::new();
        if v.tun.handshakes == 0 { out.push(v.tun.initiate(t, tai64n(), fresh_keys())); }
        // Datagrams from the peer (and only from it).
        loop {
            let s = self.sockets.get_mut::<udp::Socket>(v.udp);
            let Ok((d, meta)) = s.recv() else { break };
            if meta.endpoint.addr != ep || meta.endpoint.port != port { v.refused += 1; continue; }
            let was = v.tun.established();
            match v.tun.receive(d, t, fresh_keys) {
                Ok((got, answer)) => {
                    out.extend(answer);
                    if !was && v.tun.established() || d.first() == Some(&wgproto::MSG_RESPONSE) { v.handshake_at = Some(t); }
                    if let wgproto::Received::Packet(mut p) = got {
                        // The IP header's length drops the padding; the source must be an allowed network.
                        match wgproto::packet(&p).map(|i| (i.len, v.allows(&i.src))) {
                            Some((len, true)) => { p.truncate(len); self.rings.judge(&p, ipc::SLOT_TUN_IN); v.received += 1; }
                            _ => v.refused += 1,
                        }
                    }
                }
                Err(e) => { v.refused += 1; v.last_error = format!("{:?} message from the peer", e); }
            }
        }
        // What the firewall let out: encrypted, while the carrying socket has room.
        while out.len() < TUN_QUEUE {
            let Some(p) = self.rings.tun_out.pop_front() else { break };
            out.extend(v.tun.send(&p, t, tai64n(), fresh_keys));
            v.sent += 1;
        }
        out.extend(v.tun.tick(t, tai64n(), fresh_keys));
        let up = v.tun.established();
        let said = core::mem::replace(&mut v.said_up, up);
        let line = (up && !said).then(|| format!("vpn: handshake with {} complete (WireGuard, wgproto in netd)", v.peer_str()));
        if !out.is_empty() {
            let s = self.sockets.get_mut::<udp::Socket>(v.udp);
            for d in &out { let _ = s.send_slice(d, (ep, port)); }
            self.iface.poll(now(), &mut Phy(&mut self.rings), &mut self.sockets);
        }
        if let Some(l) = line { self.event(l); }
    }
}

fn main() -> i32 {
    // Nothing but the console, memory and messages from here on; anything else ends the process.
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC, true);
    let stack = map(STACK_BYTES, false) as u64;
    let top = (stack + STACK_BYTES as u64) & !15;
    unsafe { core::arch::asm!("mov rsp, {0}", "call {1}", "ud2", in(reg) top, in(reg) run as extern "C" fn() -> !, options(noreturn)) }
}

extern "C" fn run() -> ! {
    let mut b: Msg = [0; s::MSG_MAX + 4];
    // The start message: the adapter's MAC address (6 bytes), then a random seed (8 bytes).
    let (mac, seed) = loop {
        let (k, n) = wait_kernel(1000, &mut b);
        if k == ipc::MSG_START && n >= 15 {
            let m = &b[4..4 + n];
            break ([m[1], m[2], m[3], m[4], m[5], m[6]], u64::from_le_bytes(m[7..15].try_into().unwrap()));
        }
    };
    let ctl_bytes = (core::mem::size_of::<Ctl>() + 4095) & !4095;
    unsafe { CTL = map(ctl_bytes, true) as *mut Ctl };
    let rx = map(ipc::RING_BYTES, true);
    let tx = map(ipc::RING_BYTES, true);
    let req = map(ipc::REQ_MAX, true);
    let resp = map(ipc::RESP_MAX, true);
    let fetch = map(ipc::FETCH_MAX, true);
    let log = map(ipc::LOG_SLOTS * ipc::LOG_BYTES, true);
    put!(rx_addr, rx as u64);
    put!(tx_addr, tx as u64);
    put!(req_addr, req as u64);
    put!(resp_addr, resp as u64);
    put!(fetch_addr, fetch as u64);
    put!(log_addr, log as u64);
    put!(lease, ipc::NO_LEASE);
    put!(version, ipc::VERSION);
    put!(state, ipc::STATE_STARTING);
    // Taken before the kernel learns where the block is: a request it posts from then on is
    // answered, even one that arrives while the interface is still being set up.
    let mut done = get!(req_seq);
    fence(Ordering::SeqCst);
    put!(magic, ipc::MAGIC);
    Line::new().s("netd: ctl ").h(ctl() as u64).say();

    let mut rings = Rings { rx, tx, tx_full: 0, ra: Vec::new(), claims: Vec::new(), radio: None, names: None, tun_in: VecDeque::new(), tun_out: VecDeque::new() };
    let mut cfg = Config::new(HardwareAddress::Ethernet(EthernetAddress(mac)));
    cfg.random_seed = seed;
    let iface = Interface::new(cfg, &mut Phy(&mut rings), now());
    let mut sockets = SocketSet::new(Vec::new());
    let dhcp = sockets.add(dhcp_client(&[]));
    let mut net = Net { rings, iface, sockets, dhcp: Some(dhcp), dhcp_again: false, lease_end: 0, host: mdns::Host::new(seed.rotate_left(32)), told: &[], dns: Vec::new(), dns_manual: None, dns6: Vec::new(), dns_from: None, rng: seed | 1, ip: [0; 4], dns_cache: Vec::new(), dns_hits: 0, dns_misses: 0,
        next_port: 49152 + (seed as u16 & 0x3FFF), serve: None, lines: VecDeque::new(), fetch_base: fetch, fetch_seq: 0, vpn: None,
        apps: Vec::new(), next_sock: 1, mac, ll6: ndp::link_local(mac), nets6: ndp::Nets::default(), checks6: ndp::Checks::default(), router6: None, dhcp6: dhcp6::Client::new(mac), want6: dhcp6::Want::Nothing, dhcp6_sock: None, rs_sent: 0, rs_at: 0, ra_seen: false };
    net.v6_addrs();
    put!(state, ipc::STATE_READY);
    let (mut moved, mut moved_at) = ((0, 0, 0), uptime_ms());
    loop {
        net.poll();
        net.v6_step();
        net.vpn_look();
        net.serve_step();
        net.request(&mut done, req, resp);
        net.sock_tidy();
        net.poll();
        net.publish();
        if STOP.load(Ordering::Relaxed) { net.leave(); exit(0); }
        let at = (get!(rx_rd), get!(tx_wr), done);
        if at != moved { (moved, moved_at) = (at, uptime_ms()); }
        let quiet = net.rings.radio.is_none() && net.vpn.is_none() && uptime_ms() - moved_at > QUIET_AFTER_MS;
        let delay = net.delay(if quiet { QUIET_MS } else { IDLE_MS });
        // A connection waiting for a file or with data still to send is looked at again soon.
        let busy = net.serve.as_ref().is_some_and(|s| s.conns.iter().any(|c| c.waiting.is_some() || (c.sent < c.out.len())))
            || net.apps.iter().any(|a| a.closing.is_some());
        wait_kernel(if busy { delay.min(5) } else { delay }, &mut b);
    }
}

// ---------------------------------------------------------------- Wi-Fi
/// The Wi-Fi station (wifiproto) and the radio link it uses: 802.11 frames in Ethernet frames of `ipc::ETH_AIR`
/// over the adapter. netd is the station's only home: scanning, joining, keys and data all happen here.
struct Radio {
    sta: wifiproto::sta::Sta,
    /// The network being joined or joined (for log lines once the station has let go of it).
    ssid: String,
    failed: Option<&'static str>,
    air_in: u64, air_out: u64, too_big: u64,
    joined_at: u64,
    /// Remembered networks (`ipc::WIFI_KNOWN`) and auto-join: the next try, whether a scan for it is under way,
    /// whether the network being joined was picked by netd, and whether a `leave` paused it.
    known: Vec<(Vec<u8>, wifiproto::sta::Cred)>,
    auto_at: u64, auto_phase: Auto, auto_join: bool, paused: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Auto { Wait, Scanning, Scanned }

/// While not connected, how often netd looks for a remembered network, and after a failed attempt.
const AUTO_MS: u64 = 5_000;
const AUTO_RETRY_MS: u64 = 30_000;

impl Drop for Radio {
    fn drop(&mut self) { self.known.clear(); } // each credential zeroes itself
}

fn printable(b: &[u8]) -> String { String::from_utf8_lossy(b).chars().map(|c| if c.is_control() { '?' } else { c }).collect() }
fn mac_str(m: &[u8; 6]) -> String { format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5]) }

impl Rings {
    fn on_air(&self) -> bool { self.radio.as_ref().is_some_and(|r| r.sta.connected().is_some()) }

    /// One 802.11 frame out over the radio link.
    fn air_out(&mut self, mpdu: &[u8]) {
        let Some(r) = self.radio.as_mut() else { return };
        let mac = r.sta.mac;
        let ch = r.sta.bss.as_ref().map_or(0, |b| b.channel);
        if 14 + ipc::AIR_HDR + mpdu.len() > ipc::FRAME_MAX { r.too_big += 1; return; }
        r.air_out += 1;
        let mut f = Vec::with_capacity(14 + ipc::AIR_HDR + mpdu.len());
        f.extend_from_slice(&[0xFF; 6]);
        f.extend_from_slice(&mac);
        f.extend_from_slice(&ipc::ETH_AIR.to_be_bytes());
        f.extend_from_slice(&[1, ch, 0, 0]);
        f.extend_from_slice(mpdu);
        self.send(&f, ipc::SLOT_WIRE);
    }

    fn air_outs(&mut self, v: Vec<Vec<u8>>) { for m in v { self.air_out(&m); } }

    /// A frame heard on the radio link: to the station; data for us goes to the firewall before the stack.
    fn air_in(&mut self, f: &[u8]) {
        let Some(r) = self.radio.as_mut() else { return };
        if f.len() < 14 + ipc::AIR_HDR || f[14] != 1 { return; }
        r.air_in += 1;
        let (out, eth) = r.sta.on_frame(&f[14 + ipc::AIR_HDR..], f[16] as i8, uptime_ms());
        self.air_outs(out);
        if let Some(e) = eth { if e.len() <= ipc::FRAME_MAX { self.send(&e, ipc::SLOT_JUDGE_IN); } }
    }

    /// An Ethernet frame the firewall let out: encrypted and sent over the radio.
    fn air_send(&mut self, eth: &[u8]) {
        let Some(m) = self.radio.as_mut().and_then(|r| r.sta.send_eth(eth)) else { return };
        self.air_out(&m);
    }
}

impl Net {
    fn radio(&mut self) -> &mut Radio {
        let mac = self.mac;
        self.rings.radio.get_or_insert_with(|| Radio { sta: wifiproto::sta::Sta::new(mac), ssid: String::new(), failed: None, air_in: 0, air_out: 0, too_big: 0, joined_at: 0,
            known: Vec::new(), auto_at: 0, auto_phase: Auto::Wait, auto_join: false, paused: false })
    }

    /// The link under the stack changed (joined or left a network): a fresh DHCP lease and IPv6 addresses on the
    /// new one.
    fn relink(&mut self) {
        (self.router6, self.ra_seen, self.rs_sent, self.rs_at) = (None, false, 0, 0);
        self.dns6.clear();
        (self.dhcp6, self.want6) = (dhcp6::Client::new(self.mac), dhcp6::Want::Nothing);
        self.nets6 = ndp::Nets::default();
        self.checks6 = ndp::Checks::default();
        self.rings.ra.clear();
        self.rings.claims.clear();
        if let Some(q) = self.rings.names.as_mut() { q.clear(); }
        self.host.moved(uptime_ms());
        self.dhcp_again = false;
        // The radio carries smaller packets than the wire: a new interface, with the size of the link now in use.
        let mut cfg = Config::new(HardwareAddress::Ethernet(EthernetAddress(self.mac)));
        cfg.random_seed = self.rng;
        let old = core::mem::replace(&mut self.iface, Interface::new(cfg, &mut Phy(&mut self.rings), now()));
        self.v6_addrs();
        let Some(h) = self.dhcp else {
            // A static address goes with the machine.
            self.iface.update_ip_addrs(|a| for c in old.ip_addrs().iter().filter(|c| matches!(c, IpCidr::Ipv4(_))) { let _ = a.push(*c); });
            let router = get!(router);
            if router != [0; 4] { let _ = self.iface.routes_mut().add_default_ipv4_route(Ipv4Address::from(router)); }
            return;
        };
        self.iface.update_ip_addrs(|a| a.retain(|c| !matches!(c, IpCidr::Ipv4(_))));
        self.iface.routes_mut().remove_default_ipv4_route();
        self.sockets.get_mut::<dhcpv4::Socket>(h).reset();
        self.ip = [0; 4];
        self.dns.clear();
        self.dns_cache.clear();
        put!(ip, [0; 4]);
    }

    /// Timers and retries of the station, and what it reports.
    fn wifi_step(&mut self) {
        let Some(r) = self.rings.radio.as_mut() else { return };
        let out = r.sta.tick(uptime_ms());
        let events = r.sta.take_events();
        self.rings.air_outs(out);
        for e in events {
            let r = self.rings.radio.as_mut().unwrap();
            use wifiproto::sta::Event;
            let line = match e {
                Event::ScanDone(_) if r.auto_phase == Auto::Scanning => { r.auto_phase = Auto::Scanned; continue; }
                Event::ScanDone(n) => format!("wifi: scan found {} network(s)", n),
                Event::Authenticated | Event::Associated(_) => continue,
                Event::Connected => {
                    r.joined_at = uptime_ms();
                    let b = r.sta.bss.as_ref().unwrap();
                    let how = match b.security { wifiproto::frame::Security::Wpa2Psk => "WPA2-Personal: 4-way handshake done, CCMP keys installed",
                        wifiproto::frame::Security::Wpa3Sae => "WPA3-Personal: SAE and 4-way handshake done, CCMP keys installed, management frames protected",
                        _ => "open, unencrypted" };
                    let l = format!("wifi: joined '{}' ({}; wifiproto in netd), channel {}, {} dBm, association id {}{}", r.ssid, how, b.channel, b.signal, r.sta.aid,
                        if r.auto_join { ", by itself (a remembered network)" } else { "" });
                    self.event(l);
                    self.relink();
                    continue;
                }
                Event::Failed(why) => {
                    r.failed = Some(why);
                    if r.auto_join { r.auto_at = uptime_ms() + AUTO_RETRY_MS; }
                    format!("wifi: could not join '{}': {}", r.ssid, why)
                }
                Event::Disconnected(why, code) => {
                    let l = format!("wifi: left '{}' ({}, reason {}) after {} s, {} data frame(s) sent, {} received, {} dropped", r.ssid, why, code,
                        uptime_ms().saturating_sub(r.joined_at) / 1000, r.sta.tx_data, r.sta.rx_data, r.sta.dropped);
                    self.event(l);
                    self.relink();
                    continue;
                }
            };
            self.event(line);
        }
        self.wifi_auto();
    }

    /// Joins the strongest remembered network in range, while not connected (netd decides when, as the network's
    /// authority): a scan every `AUTO_MS`, then a join with the remembered PMK.
    fn wifi_auto(&mut self) {
        let t = uptime_ms();
        let Some(r) = self.rings.radio.as_mut() else { return };
        if r.known.is_empty() || r.paused || r.sta.state != wifiproto::sta::State::Idle { r.auto_phase = Auto::Wait; return; }
        match r.auto_phase {
            Auto::Wait if t >= r.auto_at && !r.sta.scanning() => {
                // A scan; its end (ScanDone) brings the pick.
                r.auto_phase = Auto::Scanning;
                let out = r.sta.scan(t);
                self.rings.air_outs(out);
            }
            Auto::Scanned => {
                r.auto_phase = Auto::Wait;
                r.auto_at = t + AUTO_MS;
                let pick = r.known.iter().filter_map(|(ssid, c)| r.sta.best(ssid).map(|b| (b.signal, ssid.clone(), c.clone()))).max_by_key(|x| x.0);
                let Some((_, ssid, cred)) = pick else { return };
                let f = fresh();
                r.failed = None;
                match r.sta.join_with(&ssid, cred, &f, t) {
                    Ok(out) => { r.ssid = printable(&ssid); r.auto_join = true; self.rings.air_outs(out); }
                    Err(why) => { r.auto_at = t + AUTO_RETRY_MS; let l = format!("wifi: remembered network '{}' not joined: {}", printable(&ssid), why); self.event(l); }
                }
            }
            _ => {}
        }
    }

    fn wifi_scan(&mut self) -> usize {
        let out = self.radio().sta.scan(uptime_ms());
        self.rings.air_outs(out);
        self.until(wifiproto::sta::SCAN_MS + 200, |n| n.rings.radio.as_ref().is_some_and(|r| !r.sta.scanning()).then_some(()));
        self.rings.radio.as_ref().map_or(0, |r| r.sta.seen.len())
    }

    fn wifi_status(&mut self) -> (u64, String) {
        let Some(r) = self.rings.radio.as_ref() else { return (0, String::from("wifi: radio off (no scan or join yet)")) };
        match r.sta.connected() {
            Some(b) => {
                let sec = match b.security {
                    wifiproto::frame::Security::Wpa2Psk => "WPA2-Personal, CCMP",
                    wifiproto::frame::Security::Wpa3Sae => "WPA3-Personal, CCMP, protected management frames",
                    _ => "open",
                };
                (1, format!("wifi: connected to '{}' ({}), bssid {}, channel {}, {} dBm, association id {}, {} s\nwifi: {} data frame(s) sent, {} received, {} dropped; {} air frame(s) out, {} in",
                    printable(&b.ssid), sec, mac_str(&b.bssid), b.channel, b.signal, r.sta.aid, uptime_ms().saturating_sub(r.joined_at) / 1000,
                    r.sta.tx_data, r.sta.rx_data, r.sta.dropped, r.air_out, r.air_in))
            }
            None => {
                let mut l = format!("wifi: not connected; {} network(s) heard, {} remembered{}", r.sta.seen.len(), r.known.len(),
                    if r.paused && !r.known.is_empty() { " (not joined by itself until the next join)" } else { "" });
                if let Some(f) = r.failed { l.push_str(&format!("\nwifi: last attempt: {}", f)); }
                (0, l)
            }
        }
    }

    fn wifi_request(&mut self, a: u64, payload: &[u8]) -> Result<(u64, u64, u64, Vec<u8>), String> {
        match a {
            ipc::WIFI_STATUS => { let (k, t) = self.wifi_status(); Ok((k, 0, 0, t.into_bytes())) }
            ipc::WIFI_SCAN => {
                let n = self.wifi_scan();
                let r = self.rings.radio.as_ref().unwrap();
                let mut t = String::new();
                let now = r.sta.connected().map(|b| b.bssid);
                for s in &r.sta.seen {
                    let b = &s.bss;
                    t.push_str(&format!("{}\t{}\t{}\t{}\t{}\t{}\n", if b.ssid.is_empty() { String::from("(hidden)") } else { printable(&b.ssid) }, mac_str(&b.bssid), b.channel, b.signal, b.security.name(),
                        (now == Some(b.bssid)) as u8));
                }
                Ok((n as u64, 0, 0, t.into_bytes()))
            }
            ipc::WIFI_JOIN => {
                let at = payload.iter().position(|&b| b == 0).ok_or_else(|| String::from("bad request"))?;
                let (ssid, pass) = (&payload[..at], &payload[at + 1..]);
                if ssid.is_empty() || ssid.len() > 32 { return Err(String::from("a network name has 1 to 32 bytes")); }
                if !self.rings.radio.as_ref().is_some_and(|r| r.sta.seen.iter().any(|s| s.bss.ssid == ssid)) { self.wifi_scan(); }
                let f = fresh();
                let r = self.radio();
                r.failed = None;
                // From one network to another: the first one's address goes back while there is still a way to say so.
                if r.sta.connected().is_some() && r.sta.best(ssid).is_some() { self.give_back(); }
                let r = self.radio();
                let was = r.sta.connected().is_some();
                // A remembered WPA2 network comes with its PMK (0x01 and 32 bytes: never a passphrase, which is
                // printable); a remembered WPA3 network with its passphrase, as typed.
                let out = if pass.len() == 33 && pass[0] == 1 {
                    r.sta.join_with(ssid, wifiproto::sta::Cred::Pmk(pass[1..].try_into().unwrap()), &f, uptime_ms())?
                } else {
                    r.sta.join(ssid, (!pass.is_empty()).then_some(pass), &f, uptime_ms())?
                };
                // A join that starts ends a leave's pause; one refused at once (no such network) does not.
                r.paused = false;
                r.auto_join = false;
                r.ssid = printable(ssid);
                self.rings.air_outs(out);
                if was { self.relink(); }
                // Authentication, association and the handshake: answers come in milliseconds, retries take longer.
                let done = self.until(wifiproto::sta::HANDSHAKE_MS + 1500, |n| {
                    let r = n.rings.radio.as_ref()?;
                    (r.sta.connected().is_some() || r.failed.is_some() || r.sta.state == wifiproto::sta::State::Idle).then_some(())
                });
                let r = self.rings.radio.as_ref().unwrap();
                if let Some(f) = r.failed { return Err(String::from(f)); }
                if done.is_none() || r.sta.connected().is_none() { return Err(String::from("no answer from the network")); }
                // What the kernel remembers: the PMK of WPA2 (never the passphrase), or, for WPA3, a 1 meaning "the
                // passphrase you sent" (SAE needs it each time; netd does not send it back).
                let (what, mut d) = match r.sta.credential() {
                    Some(wifiproto::sta::Cred::Pmk(k)) => (32, k.to_vec()),
                    Some(wifiproto::sta::Cred::Sae(_)) => (1, Vec::new()),
                    _ => (0, Vec::new()),
                };
                let (k, t) = self.wifi_status();
                d.extend_from_slice(t.as_bytes());
                Ok((k, what, 0, d))
            }
            ipc::WIFI_LEAVE => {
                let Some(r) = self.rings.radio.as_mut() else { return Ok((0, 0, 0, Vec::new())) };
                let was = r.sta.connected().is_some();
                r.paused = true;
                if was { self.give_back(); }
                let out = self.radio().sta.leave();
                self.rings.air_outs(out);
                self.wifi_step();
                Ok((was as u64, 0, 0, Vec::new()))
            }
            ipc::WIFI_KNOWN => {
                let mut known = Vec::new();
                let mut at = 0;
                while at < payload.len() && known.len() < ipc::WIFI_KNOWN_MAX {
                    let n = payload[at] as usize;
                    let ssid = payload.get(at + 1..at + 1 + n).ok_or_else(|| String::from("bad list"))?.to_vec();
                    at += 1 + n;
                    use wifiproto::sta::Cred;
                    let cred = match payload.get(at) {
                        Some(0) => { at += 1; Cred::Open }
                        Some(1) => { let k: [u8; 32] = payload.get(at + 1..at + 33).ok_or_else(|| String::from("bad list"))?.try_into().unwrap(); at += 33; Cred::Pmk(k) }
                        Some(2) => {
                            let n = *payload.get(at + 1).ok_or_else(|| String::from("bad list"))? as usize;
                            let w = payload.get(at + 2..at + 2 + n).ok_or_else(|| String::from("bad list"))?.to_vec();
                            at += 2 + n;
                            Cred::Sae(w)
                        }
                        _ => return Err(String::from("bad list")),
                    };
                    if !ssid.is_empty() && ssid.len() <= 32 { known.push((ssid, cred)); }
                }
                let n = known.len();
                let r = self.radio();
                let gone = r.sta.connected().is_some_and(|b| !known.iter().any(|(s, _)| *s == b.ssid));
                r.known = known;
                r.auto_at = 0;
                r.auto_phase = Auto::Wait;
                // Forgetting the network in use leaves it.
                if gone { let out = r.sta.leave(); r.paused = false; self.rings.air_outs(out); self.wifi_step(); }
                Ok((n as u64, 0, 0, Vec::new()))
            }
            _ => Err(String::from("unknown Wi-Fi request")),
        }
    }
}
