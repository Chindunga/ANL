//! The kernel and the network service (`netd`).
//!
//! The TCP/IP stack (smoltcp: ARP, IPv4, DHCP, ICMP, UDP, DNS, TCP) and the small HTTP server run in `netd`, a
//! ring-3 process under its own account with a system-call filter that leaves it the console, memory and
//! messages: no files, devices, processes or sockets. Everything that parses packets from the network runs
//! there; a frame that breaks the stack ends that process, which the kernel starts again.
//!
//! The kernel keeps the network adapter (through its ring-3 driver) and the firewall: every received frame is
//! judged by the firewall before it is copied to `netd`. It also keeps the files: the HTTP server asks the
//! kernel for each `/public` file it serves.
//!
//! Start-up: the kernel starts `netd` and sends [`MSG_START`] (the adapter's MAC address). `netd` maps the
//! control block [`Ctl`] and its buffers, fills in their addresses, sets `magic` and prints
//! `netd: ctl <hex address>` once. The kernel reads and writes the block in `netd`'s memory from then on and
//! sends [`MSG_WAKE`] whenever it has put something there (frames, a request, a file).
//!
//! Each field is written by one side only (marked below). Counters (`*_wr`, `*_rd`, `*_seq`, `*_ack`) only
//! grow, wrapping; a ring slot is the counter modulo the ring's slot count. The kernel checks every length
//! and count it reads against the limits here, and reads nothing from `netd` but this block and the buffers
//! it names.

pub const MAGIC: u32 = 0x4454_454E; // "NETD"
pub const VERSION: u32 = 4;

/// Ethernet frames in each direction: `SLOTS` slots of `SLOT_BYTES`: length (u32), a flag byte (`SLOT_*`), three
/// zero bytes, the frame.
pub const FRAME_MAX: usize = 1514;
/// Slot flags. A frame `netd` reads from a radio link (Wi-Fi) reaches it encrypted, past the firewall's view, so
/// `netd` hands each decrypted frame back for judging: in the transmit ring with `SLOT_JUDGE_IN`, which the kernel
/// returns in the receive ring with `SLOT_ADMITTED` if the firewall admits it. Likewise a frame `netd` would send
/// over the radio goes first with `SLOT_JUDGE_OUT` and comes back with `SLOT_RELEASED` if the firewall lets it out;
/// `netd` then encrypts and sends it (flag 0). So the firewall's rules and connection tracking cover radio links as
/// they cover the wire. Frames on the wire carry flag 0 both ways.
pub const SLOT_WIRE: u8 = 0;
pub const SLOT_JUDGE_IN: u8 = 1;
pub const SLOT_JUDGE_OUT: u8 = 2;
pub const SLOT_ADMITTED: u8 = 3;
pub const SLOT_RELEASED: u8 = 4;
/// The same for packets inside the VPN tunnel, which the firewall would otherwise see only encrypted. They have no
/// Ethernet header of their own: `netd` puts one with zero addresses before them. `SLOT_TUN_IN` (decrypted, from the
/// peer) comes back as `SLOT_TUN_ADMITTED`, `SLOT_TUN_OUT` (to be encrypted) as `SLOT_TUN_RELEASED`.
pub const SLOT_TUN_IN: u8 = 5;
pub const SLOT_TUN_OUT: u8 = 6;
pub const SLOT_TUN_ADMITTED: u8 = 7;
pub const SLOT_TUN_RELEASED: u8 = 8;
/// The most frames waiting to come back from judging; more are dropped.
pub const JUDGED_MAX: usize = 64;
pub const SLOTS: usize = 64;
pub const SLOT_BYTES: usize = 1536;
pub const RING_BYTES: usize = SLOTS * SLOT_BYTES;
/// Request payload (kernel to `netd`), answer payload (`netd` to kernel), and a served file.
pub const REQ_MAX: usize = 16 << 10;
pub const RESP_MAX: usize = 1 << 20;
pub const FETCH_MAX: usize = 4 << 20;
pub const PATH_MAX: usize = 512;
pub const CTYPE_MAX: usize = 64;
/// Log lines from `netd`: `LOG_SLOTS` slots of `LOG_BYTES`: kind (`LOG_*`), then text, zero-padded.
pub const LOG_SLOTS: usize = 32;
pub const LOG_BYTES: usize = 256;
pub const LOG_EVENT: u8 = 0;
pub const LOG_HTTP: u8 = 1;

/// Messages from the kernel (the first byte; sender pid 0).
pub const MSG_START: u8 = 1;
pub const MSG_WAKE: u8 = 2;

/// Requests (`req_op`). Arguments in `req_a..req_d`, payload in the request buffer; answers in
/// `resp_a..resp_c` and the answer buffer. `resp_status` is `ST_OK`, or `ST_ERR` with the reason as text.
pub const OP_RESOLVE: u32 = 1; // a = 1 for AAAA; payload: name. Answer: addresses (4 bytes each, 16 for AAAA); a = ms, b = cache seconds left + 1 (0: asked the server)
pub const OP_UDP: u32 = 2; // a = address, b = port, c = ms; payload: data. Answer: the reply datagram
pub const OP_TCP: u32 = 3; // a = address, b = port, c = ms; payload: request. Answer: data; a = handshake ms, b = total ms
pub const OP_PING: u32 = 4; // a = address, b = sequence. Answer: a = round trip ms (ST_ERR: no reply)
pub const OP_SERVE: u32 = 5; // b = port
pub const OP_UNSERVE: u32 = 6;
pub const OP_DNS_LIST: u32 = 7; // Answer: lines "name<TAB>address,...<TAB>seconds<TAB>A|AAAA"; a = hits, b = misses
pub const OP_DNS_FLUSH: u32 = 8;
/// The WireGuard tunnel: a = `VPN_UP` (payload: the wg-quick style configuration text; answer: a = the local UDP port
/// the file asks to listen on, 0 for none), `VPN_DOWN`, `VPN_STATUS` (answer: status lines; a = 1 when a session is up)
/// or `VPN_PING` (b = IPv4 address inside the tunnel, or its IPv6 one as the payload; a = round trip ms).
pub const OP_VPN: u32 = 9;
pub const VPN_UP: u64 = 1;
pub const VPN_DOWN: u64 = 2;
pub const VPN_STATUS: u64 = 3;
pub const VPN_PING: u64 = 4;
/// Wi-Fi (`wifiproto` in netd), a = `WIFI_STATUS` (answer: status lines; a = 1 when connected), `WIFI_SCAN` (answer:
/// one line per network: "ssid<TAB>bssid<TAB>channel<TAB>signal dBm<TAB>security"; a = networks), `WIFI_JOIN`
/// (payload: the SSID, a zero byte, then the passphrase, nothing for an open network, or 0x01 and the 32-byte PMK of a
/// remembered one; scan lines end with a sixth field, 1 for the network in use; answer: b = 32 and the network's PMK
/// as the first 32 bytes of the payload on a WPA2 network, so the kernel can remember it, then the status line),
/// `WIFI_LEAVE` (a = 1 if it was connected; netd joins no remembered network by itself until the next join) or
/// `WIFI_KNOWN` (payload: the remembered networks, each a length byte, the SSID, then 0 for an open network or 1 and
/// its 32-byte PMK; netd joins the strongest one in range by itself while not connected). The passphrase is never
/// logged or kept past the join: only the PMK is, in netd's memory and in the kernel's `WIFI_FILE`.
pub const OP_WIFI: u32 = 20;
pub const WIFI_STATUS: u64 = 1;
pub const WIFI_SCAN: u64 = 2;
pub const WIFI_JOIN: u64 = 3;
pub const WIFI_LEAVE: u64 = 4;
pub const WIFI_KNOWN: u64 = 5;
/// The most remembered networks.
pub const WIFI_KNOWN_MAX: usize = 32;
/// The radio link over the adapter (a simulated medium: QEMU tests and an access point on the host): each 802.11
/// MPDU travels in an Ethernet frame of this EtherType, broadcast, after a 4-byte air header: version 1, channel,
/// signal (dBm, signed), 0.
pub const ETH_AIR: u16 = 0x88B5;
pub const AIR_HDR: usize = 4;
/// The tunnel's MTU: 1500 less the outer IPv4 (20), UDP (8) and WireGuard (32) headers.
pub const VPN_MTU: usize = 1420;
/// Application sockets (`CALL_NET_*`, ABI 1.16). The kernel keeps which process owns each id and checks
/// permissions; netd knows only ids. Non-blocking: every op answers at once.
/// `OP_SOCK_OPEN`: a = `SOCK_TCP` or `SOCK_UDP`, b = IPv4 address (0 with an IPv6 address of 16 bytes as the
/// payload), c = port. Answer: a = id. A peer from IPv6 comes as `PEER_V6 | port` with its address as the first
/// 16 bytes of the answer's payload.
/// `OP_SOCK_SEND`: a = id; payload: the bytes. Answer: a = bytes taken.
/// `OP_SOCK_RECV`: a = id, b = most bytes. Answer: the bytes; a = `SOCK_ST_*`.
/// `OP_SOCK_CLOSE`: a = id.
pub const OP_SOCK_OPEN: u32 = 10;
pub const OP_SOCK_SEND: u32 = 11;
pub const OP_SOCK_RECV: u32 = 12;
pub const OP_SOCK_CLOSE: u32 = 13;
/// `OP_SOCK_LISTEN`: a = `SOCK_TCP` or `SOCK_UDP`, c = port. Answer: a = id. A TCP listener keeps
/// `LISTEN_BACKLOG` connections waiting; `OP_SOCK_RECV` on it (b = 1 if the owner may take another connection,
/// 0 if not) answers a = `SOCK_ST_LISTENING`, or `SOCK_ST_ACCEPTED` with b = the new connection's id and c =
/// the peer (`peer_arg`). A UDP listener takes datagrams from anyone: `OP_SOCK_RECV` answers c = the sender
/// (`peer_arg`, 0 with nothing received), and `OP_SOCK_SEND` goes to the sender of the last datagram received.
pub const OP_SOCK_LISTEN: u32 = 14;
/// `OP_SOCK_SET`: a = id, b = `SET_*`, c = its value (milliseconds for times). TCP connections only.
pub const OP_SOCK_SET: u32 = 21;
/// `OP_NAME`: the computer's name on the local network. a = 1: others may find it by that name (payload), which netd
/// then gives the DHCP server and answers for as `<name>.local` (RFC 6762); a = 0: nobody is told a name. What others
/// find it by is in `Ctl::name`.
pub const OP_NAME: u32 = 22;
/// The multicast DNS port, open in the firewall while others may find the computer by its name.
pub const MDNS_PORT: u16 = 5353;
/// The longest name others find the computer by: 32 letters, a number when another has it, and `.local`.
pub const NAME_BYTES: usize = 48;
pub const SET_FINISH: u64 = 1;
pub const SET_NODELAY: u64 = 2;
pub const SET_KEEPALIVE: u64 = 3;
pub const SET_TIMEOUT: u64 = 4;
/// `OP_PING6`: payload = the IPv6 address (16 bytes), b = sequence number. Answer: a = milliseconds.
pub const OP_PING6: u32 = 15;
/// `OP_V6`: answer a = 1 with an address made from a router's prefix; payload = link-local address, those
/// addresses, the default router, the temporary addresses (the one for new connections first), the IPv6 resolvers
/// (`, ` between several) and the resolver that answered last, one a line (empty when there is none).
pub const OP_V6: u32 = 16;
/// `OP_DNS_SERVER`: a = the resolver's IPv4 address (0: back to those DHCP named), or the payload its IPv6 one (16 bytes), b = its port (0: 53).
/// Answer: a line saying which resolvers are asked. Empties the cache.
pub const OP_DNS_SERVER: u32 = 17;
/// `OP_IFCONFIG`: a = the IPv4 address (`addr_arg`) | prefix length << 32, b = the router (0: none), c = the
/// resolver (0: none). a = 0: back to DHCP. Answer: a line saying what is configured.
pub const OP_IFCONFIG: u32 = 18;
/// `OP_SOCK_POLL`: payload = connection ids (u32, little-endian). Answer: one byte per id, `READY_*` bits; nothing
/// is taken from the connections.
pub const OP_SOCK_POLL: u32 = 19;
/// A receive would report something: data, a datagram, a taken connection, the end or a failure.
pub const READY_READ: u8 = 1;
/// A send would take bytes now.
pub const READY_WRITE: u8 = 2;
/// No such connection (closed or never opened).
pub const READY_GONE: u8 = 0x80;
pub const PEER_V6: u64 = 1 << 63;
pub const SOCK_ST_LISTENING: u64 = 4;
pub const SOCK_ST_ACCEPTED: u64 = 5;
pub const LISTEN_BACKLOG: usize = 4;
/// Address and port in one argument: address << 16 | port.
pub const fn peer_arg(a: [u8; 4], port: u16) -> u64 { ((u32::from_be_bytes(a) as u64) << 16) | port as u64 }
pub const fn arg_peer(v: u64) -> ([u8; 4], u16) { (((v >> 16) as u32).to_be_bytes(), v as u16) }
pub const SOCK_TCP: u64 = 1;
pub const SOCK_UDP: u64 = 2;
/// `OP_SOCK_OPEN` only, no address or port: multicast DNS questions (RFC 6762 §5.1). `OP_SOCK_SEND` goes to
/// 224.0.0.251:5353, `OP_SOCK_RECV` answers what anyone sends back from port 5353. The kernel opens it for
/// `printd` alone.
pub const SOCK_MDNS: u64 = 3;
pub const SOCK_ST_OPENING: u64 = 0;
pub const SOCK_ST_OPEN: u64 = 1;
pub const SOCK_ST_EOF: u64 = 2;
pub const SOCK_ST_CLOSED: u64 = 3;
/// How long a TCP connection may take to open, and how long a closing one may take to finish.
pub const SOCK_CONNECT_MS: u64 = 10_000;
pub const SOCK_LINGER_MS: u64 = 2_000;
pub const ST_OK: u32 = 0;
pub const ST_ERR: u32 = 1;

pub const STATE_STARTING: u32 = 0;
pub const STATE_READY: u32 = 1;

/// No DHCP lease time.
pub const NO_LEASE: u32 = u32::MAX;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Ctl {
    pub magic: u32,
    pub version: u32,
    // ---- netd: state, buffers, configuration
    pub state: u32,
    pub prefix: u32,
    pub rx_addr: u64,
    pub tx_addr: u64,
    pub req_addr: u64,
    pub resp_addr: u64,
    pub fetch_addr: u64,
    pub log_addr: u64,
    pub ip: [u8; 4],
    pub router: [u8; 4],
    pub dns: [u8; 4],
    pub server: [u8; 4],
    pub lease: u32,
    pub serve_port: u32,
    pub dns_hits: u64,
    pub dns_misses: u64,
    pub serve_hits: u64,
    /// The name others on the link find this computer by, padded with zeros; empty while there is none.
    pub name: [u8; NAME_BYTES],
    // ---- frames: wire to netd (kernel writes rx_wr, netd rx_rd); netd to wire (netd tx_wr, kernel tx_rd)
    pub rx_wr: u32,
    pub rx_rd: u32,
    pub tx_wr: u32,
    pub tx_rd: u32,
    // ---- kernel: one request at a time
    pub req_seq: u32,
    pub req_op: u32,
    pub req_len: u32,
    pub req_pad: u32,
    pub req_a: u64,
    pub req_b: u64,
    pub req_c: u64,
    pub req_d: u64,
    // ---- netd: the answer to request `resp_seq`
    pub resp_seq: u32,
    pub resp_status: u32,
    pub resp_len: u32,
    pub resp_pad: u32,
    pub resp_a: u64,
    pub resp_b: u64,
    pub resp_c: u64,
    // ---- netd: log lines
    pub log_wr: u32,
    pub log_rd: u32, // kernel
    // ---- netd: a file the HTTP server wants (fetch_seq), with its path
    pub fetch_seq: u32,
    pub fetch_len: u32,
    pub fetch_path: [u8; PATH_MAX],
    // ---- kernel: the answer to fetch `fetch_ack`
    pub fetch_ack: u32,
    pub fetch_status: u32,
    pub fetch_body: u32,
    pub fetch_pad: u32,
    pub fetch_ctype: [u8; CTYPE_MAX],
}

/// IPv4 address bytes as a request argument, and back.
pub fn addr_arg(a: [u8; 4]) -> u64 { u32::from_be_bytes(a) as u64 }
pub fn arg_addr(v: u64) -> [u8; 4] { (v as u32).to_be_bytes() }
