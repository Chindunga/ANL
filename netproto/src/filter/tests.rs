extern crate std;
use super::*;
use alloc::vec;
use alloc::vec::Vec;

const ME: [u8; 4] = [10, 0, 2, 15];
const GW: [u8; 4] = [10, 0, 2, 2];
const FAR: [u8; 4] = [93, 184, 216, 34];

fn eth(ip: Vec<u8>) -> Vec<u8> {
    let mut f = vec![0xff; 12];
    f.extend_from_slice(&[0x08, 0x00]);
    f.extend(ip);
    f
}
fn ip(proto: u8, src: [u8; 4], dst: [u8; 4], frag: u16, payload: &[u8]) -> Vec<u8> {
    let mut h = vec![0x45, 0, 0, 0, 0, 1];
    h.extend_from_slice(&frag.to_be_bytes());
    h.extend_from_slice(&[64, proto, 0, 0]);
    h.extend_from_slice(&src);
    h.extend_from_slice(&dst);
    let len = (h.len() + payload.len()) as u16;
    h[2..4].copy_from_slice(&len.to_be_bytes());
    h.extend_from_slice(payload);
    h
}
fn tcp_hdr(sp: u16, dp: u16, flags: u8) -> Vec<u8> {
    let mut t = vec![0u8; 20];
    t[0..2].copy_from_slice(&sp.to_be_bytes());
    t[2..4].copy_from_slice(&dp.to_be_bytes());
    t[12] = 0x50;
    t[13] = flags;
    t
}
fn tcp(src: [u8; 4], sp: u16, dst: [u8; 4], dp: u16, flags: u8) -> Vec<u8> { eth(ip(6, src, dst, 0, &tcp_hdr(sp, dp, flags))) }
fn udp_hdr(sp: u16, dp: u16) -> Vec<u8> {
    let mut u = vec![0u8; 12];
    u[0..2].copy_from_slice(&sp.to_be_bytes());
    u[2..4].copy_from_slice(&dp.to_be_bytes());
    u
}
fn udp(src: [u8; 4], sp: u16, dst: [u8; 4], dp: u16) -> Vec<u8> { eth(ip(17, src, dst, 0, &udp_hdr(sp, dp))) }
fn echo(src: [u8; 4], dst: [u8; 4], ty: u8, id: u16) -> Vec<u8> {
    let mut m = vec![ty, 0, 0, 0];
    m.extend_from_slice(&id.to_be_bytes());
    m.extend_from_slice(&[0, 1, 1, 2, 3, 4]);
    eth(ip(1, src, dst, 0, &m))
}
/// An ICMP error from `from` to `to` about a frame `inner` (an IPv4 packet without the Ethernet header).
fn icmp_err(from: [u8; 4], to: [u8; 4], ty: u8, inner: &[u8]) -> Vec<u8> {
    let mut m = vec![ty, 3, 0, 0, 0, 0, 0, 0];
    m.extend_from_slice(&inner[..inner.len().min(28)]);
    eth(ip(1, from, to, 0, &m))
}

// IPv6: QEMU's user network prefix.
const ME6: [u8; 16] = [0xfe, 0xc0, 0, 0, 0, 0, 0, 0, 0x50, 0x54, 0, 0xff, 0xfe, 0x12, 0x34, 0x56];
const GW6: [u8; 16] = [0xfe, 0xc0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
const FAR6: [u8; 16] = [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x99];

fn eth6(ip: Vec<u8>) -> Vec<u8> {
    let mut f = vec![0x33; 12];
    f.extend_from_slice(&[0x86, 0xdd]);
    f.extend(ip);
    f
}
/// An IPv6 packet; `ext` is a chain of extension headers to put first, each (type, bytes).
fn ip6(next: u8, src: [u8; 16], dst: [u8; 16], ext: &[(u8, Vec<u8>)], payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    let first = ext.first().map_or(next, |e| e.0);
    for (i, (_, b)) in ext.iter().enumerate() {
        let mut b = b.clone();
        b[0] = ext.get(i + 1).map_or(next, |e| e.0);
        body.extend(b);
    }
    body.extend_from_slice(payload);
    let mut h = vec![0x60, 0, 0, 0];
    h.extend_from_slice(&(body.len() as u16).to_be_bytes());
    h.extend_from_slice(&[first, 64]);
    h.extend_from_slice(&src);
    h.extend_from_slice(&dst);
    h.extend(body);
    h
}
fn tcp6(src: [u8; 16], sp: u16, dst: [u8; 16], dp: u16, flags: u8) -> Vec<u8> { eth6(ip6(6, src, dst, &[], &tcp_hdr(sp, dp, flags))) }
fn udp6(src: [u8; 16], sp: u16, dst: [u8; 16], dp: u16) -> Vec<u8> { eth6(ip6(17, src, dst, &[], &udp_hdr(sp, dp))) }
fn icmp6(src: [u8; 16], dst: [u8; 16], ty: u8, rest: &[u8]) -> Vec<u8> {
    let mut m = vec![ty, 0, 0, 0];
    m.extend_from_slice(rest);
    eth6(ip6(58, src, dst, &[], &m))
}

const SYN: u8 = 0x02;
const SYNACK: u8 = 0x12;
const ACK: u8 = 0x10;
const FINACK: u8 = 0x11;
const RST: u8 = 0x04;

#[test]
fn not_judged_frames_pass() {
    let mut fw = Firewall::default();
    let mut arp = vec![0xff; 12];
    arp.extend_from_slice(&[0x08, 0x06]);
    arp.extend_from_slice(&[0; 28]);
    assert!(fw.admit(&arp, 0));
    let mut lldp = vec![0xff; 12];
    lldp.extend_from_slice(&[0x88, 0xcc]);
    lldp.extend_from_slice(&[0x60; 60]);
    assert!(fw.admit(&lldp, 0));
    assert_eq!(fw.passed, 2);
    // IPv6 is judged: an unknown next header from outside falls to the inbound policy.
    let mut v6 = vec![0xff; 12];
    v6.extend_from_slice(&[0x86, 0xdd]);
    v6.extend_from_slice(&[0x60; 60]);
    assert!(!fw.admit(&v6, 0));
}

#[test]
fn inbound_denied_by_default_outbound_replies_pass() {
    let mut fw = Firewall::default();
    // Nobody asked: dropped.
    assert!(!fw.admit(&tcp(FAR, 4444, ME, 22, SYN), 0));
    assert!(!fw.admit(&udp(FAR, 4444, ME, 5353), 0));
    assert!(!fw.admit(&echo(FAR, ME, 8, 7), 0));
    assert_eq!(fw.dropped, 3);
    // This machine connects out: the replies pass, others from the same host do not.
    assert!(fw.release(&tcp(ME, 50000, FAR, 80, SYN), 10));
    assert!(fw.admit(&tcp(FAR, 80, ME, 50000, SYNACK), 20));
    assert!(fw.release(&tcp(ME, 50000, FAR, 80, ACK), 30));
    assert!(!fw.admit(&tcp(FAR, 81, ME, 50000, SYNACK), 40), "a different far port is another connection");
    assert!(!fw.admit(&tcp(FAR, 80, ME, 50001, SYNACK), 40), "a different local port is another connection");
    assert!(!fw.admit(&tcp([1, 2, 3, 4], 80, ME, 50000, SYNACK), 40), "a different host is another connection");
    let (k, f) = fw.flows().next().unwrap();
    assert_eq!((k.proto, k.lport, k.raddr, k.rport), (Proto::Tcp, 50000, v4(FAR), 80));
    assert_eq!(f.stage, Stage::Open);
    assert!(!f.inbound);
    assert_eq!((f.frames_in, f.frames_out), (1, 2));
    // DNS over UDP and a ping.
    assert!(fw.release(&udp(ME, 40000, GW, 53), 50));
    assert!(fw.admit(&udp(GW, 53, ME, 40000), 60));
    assert!(fw.release(&echo(ME, GW, 8, 99), 70));
    assert!(fw.admit(&echo(GW, ME, 0, 99), 80));
    assert!(!fw.admit(&echo(GW, ME, 0, 98), 80), "an echo reply with another id");
    assert_eq!(fw.tracked, 4, "the SYN-ACK, the ACK out, the DNS answer and the echo reply");
}

#[test]
fn policy_allow_restores_the_old_behaviour() {
    let mut fw = Firewall::default();
    fw.set_policy(false, false);
    assert!(fw.admit(&tcp(FAR, 4444, ME, 22, SYN), 0));
    assert!(fw.admit(&udp(FAR, 1, ME, 2), 0));
    fw.set_policy(true, true);
    assert!(!fw.release(&udp(ME, 3, FAR, 4), 0));
    // Replies to connections from outside still go out.
    assert!(fw.release(&tcp(ME, 22, FAR, 4444, SYNACK), 0));
    assert_eq!(fw.blocked, 1);
}

#[test]
fn services_take_connections() {
    let mut fw = Firewall::default();
    assert!(!fw.admit(&tcp(GW, 33000, ME, 80, SYN), 0));
    fw.listen(Proto::Tcp, 80, true);
    assert!(fw.admit(&tcp(GW, 33001, ME, 80, SYN), 0));
    assert!(!fw.admit(&udp(GW, 33001, ME, 80), 0), "the service listens on TCP only");
    assert!(fw.release(&tcp(ME, 80, GW, 33001, SYNACK), 1));
    let (_, f) = fw.flows().next().unwrap();
    assert!(f.inbound);
    // An explicit rule overrides it.
    fw.add(parse_rule(&["deny", "tcp", "80"]).unwrap());
    assert!(!fw.admit(&tcp(GW, 33002, ME, 80, SYN), 2));
    fw.listen(Proto::Tcp, 80, false);
    fw.rules.clear();
    assert!(!fw.admit(&tcp(GW, 33003, ME, 80, SYN), 3));
}

#[test]
fn rules_without_a_port_spare_tracked_replies() {
    let mut fw = Firewall::default();
    fw.set_policy(false, false);
    fw.add(parse_rule(&["deny", "in", "tcp"]).unwrap());
    assert!(!fw.admit(&tcp(FAR, 1234, ME, 22, SYN), 0));
    assert!(!fw.admit(&tcp(FAR, 1234, ME, 55555, SYN), 0), "no ephemeral-port exception any more");
    assert!(fw.release(&tcp(ME, 55555, FAR, 443, SYN), 0));
    assert!(fw.admit(&tcp(FAR, 443, ME, 55555, SYNACK), 0), "a reply to this machine's own connection passes");
    // A rule naming the far network does not spare it either way: it is about where frames come from.
    fw.add(parse_rule(&["deny", "in", "tcp", "from", "93.184.0.0/16"]).unwrap());
    assert!(fw.admit(&tcp(FAR, 443, ME, 55555, ACK), 0), "port-less rules leave tracked connections alone");
    // ICMP rules cover every ICMP frame, replies included.
    fw.add(parse_rule(&["deny", "icmp"]).unwrap());
    assert!(fw.release(&echo(ME, GW, 8, 5), 0));
    assert!(!fw.admit(&echo(GW, ME, 0, 5), 0));
}

#[test]
fn port_rules_still_apply_to_tracked_frames() {
    let mut fw = Firewall::default();
    fw.listen(Proto::Tcp, 80, true);
    assert!(fw.admit(&tcp(GW, 40000, ME, 80, SYN), 0));
    fw.add(parse_rule(&["deny", "tcp", "80"]).unwrap());
    assert!(!fw.admit(&tcp(GW, 40000, ME, 80, ACK), 1), "deny tcp 80 cuts the open connection too");
    fw.add(parse_rule(&["deny", "out", "tcp", "443"]).unwrap());
    assert!(!fw.release(&tcp(ME, 50000, FAR, 443, SYN), 2));
}

#[test]
fn tcp_lifetimes() {
    let mut fw = Firewall::default();
    assert!(fw.release(&tcp(ME, 50000, FAR, 80, SYN), 0));
    // Unanswered, the entry ends after 30 s.
    assert!(!fw.admit(&tcp(FAR, 80, ME, 50000, SYNACK), 31_000));
    assert!(fw.release(&tcp(ME, 50001, FAR, 80, SYN), 40_000));
    assert!(fw.admit(&tcp(FAR, 80, ME, 50001, SYNACK), 40_010));
    // Open: half an hour without frames is fine.
    assert!(fw.admit(&tcp(FAR, 80, ME, 50001, ACK), 40_010 + 29 * 60_000));
    // After a FIN, ten seconds.
    assert!(fw.release(&tcp(ME, 50001, FAR, 80, FINACK), 2_000_000));
    assert!(fw.admit(&tcp(FAR, 80, ME, 50001, FINACK), 2_005_000));
    assert!(!fw.admit(&tcp(FAR, 80, ME, 50001, ACK), 2_016_000));
    assert_eq!(fw.flow_count(), 0);
    // An RST closes the same way.
    assert!(fw.release(&tcp(ME, 50002, FAR, 80, SYN), 3_000_000));
    assert!(fw.admit(&tcp(FAR, 80, ME, 50002, RST), 3_000_001));
    assert!(!fw.admit(&tcp(FAR, 80, ME, 50002, ACK), 3_011_000));
}

#[test]
fn inbound_tcp_starts_only_with_a_syn() {
    let mut fw = Firewall::default();
    fw.set_policy(false, false);
    assert!(fw.admit(&tcp(FAR, 1, ME, 2, ACK), 0));
    assert_eq!(fw.flow_count(), 0, "a stray ACK from outside is not tracked");
    assert!(fw.admit(&tcp(FAR, 1, ME, 2, SYNACK), 0));
    assert_eq!(fw.flow_count(), 0);
    assert!(fw.admit(&tcp(FAR, 1, ME, 2, SYN), 0));
    assert_eq!(fw.flow_count(), 1);
    // Outbound connections that were open before a restart are picked up.
    let mut fw = Firewall::default();
    assert!(fw.release(&tcp(ME, 50000, FAR, 22, ACK), 0));
    assert!(fw.admit(&tcp(FAR, 22, ME, 50000, ACK), 1));
    assert_eq!(fw.flows().next().unwrap().1.stage, Stage::Open);
    // An outbound RST starts nothing.
    assert!(fw.release(&tcp(ME, 50001, FAR, 22, RST), 0));
    assert_eq!(fw.flow_count(), 1);
}

#[test]
fn udp_lifetimes() {
    let mut fw = Firewall::default();
    assert!(fw.release(&udp(ME, 40000, GW, 53), 0));
    assert!(!fw.admit(&udp(GW, 53, ME, 40000), 61_000), "unanswered UDP ends after 60 s");
    assert!(fw.release(&udp(ME, 40001, GW, 53), 100_000));
    assert!(fw.admit(&udp(GW, 53, ME, 40001), 100_001));
    assert!(fw.admit(&udp(GW, 53, ME, 40001), 100_001 + 170_000), "answered UDP lasts 180 s");
}

#[test]
fn dhcp_broadcast_answer() {
    let mut fw = Firewall::default();
    assert!(fw.release(&udp([0; 4], 68, [255; 4], 67), 0));
    assert!(fw.admit(&udp(GW, 67, [255; 4], 68), 5), "an offer to the broadcast address");
    assert!(fw.admit(&udp(GW, 67, ME, 68), 6), "an offer to the address it offers");
    assert!(!fw.admit(&udp(GW, 67, ME, 69), 7));
    assert!(fw.flows().any(|(k, _)| k.raddr == v4(GW) && k.lport == 68), "the server who answered is tracked");
    // Renewal later is unicast and tracked directly.
    assert!(fw.release(&udp(ME, 68, GW, 67), 1_000_000));
    assert!(fw.admit(&udp(GW, 67, ME, 68), 1_000_001));
}

#[test]
fn icmp_errors_about_tracked_connections() {
    let mut fw = Firewall::default();
    // A UDP datagram to a closed port: the "port unreachable" passes.
    let out = ip(17, ME, GW, 0, &udp_hdr(40000, 9));
    assert!(fw.release(&eth(out.clone()), 0));
    assert!(fw.admit(&icmp_err(GW, ME, 3, &out), 1));
    // One about something this machine never sent does not.
    let other = ip(17, ME, GW, 0, &udp_hdr(40001, 9));
    assert!(!fw.admit(&icmp_err(GW, ME, 3, &other), 1));
    // Time exceeded on the way to a host that was pinged.
    assert!(fw.release(&echo(ME, FAR, 8, 77), 2));
    let mut ping = ip(1, ME, FAR, 0, &[8, 0, 0, 0, 0, 77, 0, 1]);
    ping.truncate(28);
    assert!(fw.admit(&icmp_err(GW, ME, 11, &ping), 3));
    // Errors do not start entries.
    let n = fw.flow_count();
    assert!(fw.release(&icmp_err(ME, FAR, 3, &ip(17, FAR, ME, 0, &udp_hdr(5, 6))), 4));
    assert_eq!(fw.flow_count(), n);
    // An error this machine sends about a connection from outside it took passes under a deny out policy.
    fw.set_policy(true, true);
    fw.listen(Proto::Udp, 7, true);
    let req = ip(17, FAR, ME, 0, &udp_hdr(5000, 7));
    assert!(fw.admit(&eth(req.clone()), 5));
    assert!(fw.release(&icmp_err(ME, FAR, 3, &req), 6));
    assert!(!fw.release(&icmp_err(ME, FAR, 3, &ip(17, FAR, ME, 0, &udp_hdr(5001, 7))), 6));
}

#[test]
fn later_fragments_follow_their_host() {
    let mut fw = Firewall::default();
    let frag = eth(ip(17, GW, ME, 185, &[0; 16]));
    assert!(!fw.admit(&frag, 0));
    assert!(fw.release(&udp(ME, 40000, GW, 53), 0));
    assert!(fw.admit(&frag, 1));
    assert!(!fw.admit(&eth(ip(17, FAR, ME, 185, &[0; 16])), 1));
}

#[test]
fn table_is_bounded() {
    let mut fw = Firewall::default();
    for i in 0..(FLOWS_MAX as u32 + 100) {
        let a = i.to_be_bytes();
        assert!(fw.release(&udp(ME, 40000, [1, a[1], a[2], a[3]], 53), i as u64));
    }
    assert_eq!(fw.flow_count(), FLOWS_MAX);
    assert_eq!(fw.flows_evicted, 100);
    // The newest survived, the oldest went.
    let a = (FLOWS_MAX as u32 + 99).to_be_bytes();
    assert!(fw.admit(&udp([1, a[1], a[2], a[3]], 53, ME, 40000), 10_000));
    assert!(!fw.admit(&udp([1, 0, 0, 0], 53, ME, 40000), 10_000));
    // Expired entries are swept.
    assert!(fw.release(&udp(ME, 1, GW, 2), 1_000_000));
    assert_eq!(fw.flow_count(), 1);
}

#[test]
fn malformed_frames_do_not_panic() {
    let mut fw = Firewall::default();
    let good = [tcp(FAR, 80, ME, 50000, SYNACK), udp(GW, 53, ME, 40000), echo(GW, ME, 0, 1),
        icmp_err(GW, ME, 3, &ip(17, ME, GW, 0, &udp_hdr(1, 2))), icmp_err(GW, ME, 3, &ip(1, ME, GW, 0, &[8, 0, 0, 0, 0, 1]))];
    // Every truncation of every frame, both directions.
    for f in &good {
        for n in 0..=f.len() { fw.admit(&f[..n], 0); fw.release(&f[..n], 0); }
    }
    // Bad header lengths and versions.
    for f in &good {
        for b in [0x40u8, 0x41, 0x44, 0x46, 0x4f, 0x60, 0x00, 0xff] {
            let mut g = f.clone();
            g[14] = b;
            fw.admit(&g, 0);
            fw.release(&g, 0);
        }
    }
    // A cheap generator of junk: every byte of every frame flipped through some values.
    let mut x: u32 = 1;
    for f in &good {
        for i in 14..f.len() {
            for _ in 0..8 {
                x ^= x << 13; x ^= x >> 17; x ^= x << 5;
                let mut g = f.clone();
                g[i] = x as u8;
                let cut = (x >> 8) as usize % (g.len() + 1);
                fw.admit(&g[..cut.max(i)], (x >> 16) as u64);
                fw.release(&g, (x >> 16) as u64);
            }
        }
    }
    assert!(fw.flow_count() <= FLOWS_MAX);
    // A frame claiming a 60-byte header in 34 bytes is not judged by its "ports".
    let mut short = tcp(FAR, 80, ME, 22, SYN);
    short[14] = 0x4f;
    short.truncate(40);
    assert!(classify(&short).is_none());
}

#[test]
fn icmp_echo_id_is_not_a_port_for_rules() {
    let mut fw = Firewall::default();
    fw.set_policy(false, false);
    fw.add(parse_rule(&["deny", "in", "any", "80"]).unwrap());
    assert!(fw.admit(&echo(GW, ME, 8, 80), 0), "an echo with id 80 is not port 80");
    assert!(!fw.admit(&udp(GW, 1, ME, 80), 0));
}

#[test]
fn save_and_load() {
    let mut fw = Firewall::default();
    fw.add(parse_rule(&["deny", "out", "icmp", "to", "10.0.2.0/24"]).unwrap());
    fw.add(parse_rule(&["allow", "tcp", "22", "from", "10.0.0.0/8"]).unwrap());
    fw.set_policy(true, true);
    let text = fw.save_text();
    assert!(text.contains("policy in deny\npolicy out deny\n"));
    let mut g = Firewall::default();
    assert_eq!(g.load_text(&text), 2);
    assert_eq!(g.rules, fw.rules);
    assert!(g.deny_in && g.deny_out && !g.dirty);
    // Files from before policies existed load with the defaults.
    let mut h = Firewall::default();
    assert_eq!(h.load_text("deny in tcp 80\nnonsense here\npolicy sideways\n"), 1);
    assert!(h.deny_in && !h.deny_out);
    assert_eq!(parse_policy(&["policy", "in", "allow"]), Ok((false, false)));
    assert!(parse_policy(&["policy", "up", "allow"]).is_err());
    h.reset();
    assert!(h.rules.is_empty() && h.deny_in && !h.deny_out && h.dirty);
}

#[test]
fn rule_words_round_trip() {
    for w in ["allow in tcp 80", "deny out udp 53 to 1.1.1.1/32", "deny in icmp from 192.168.0.0/16", "allow out any"] {
        let parts: Vec<&str> = w.split_whitespace().collect();
        assert_eq!(rule_words(&parse_rule(&parts).unwrap()), w);
    }
    assert!(parse_rule(&["deny", "icmp", "5"]).is_err());
    assert!(parse_rule(&["deny", "tcp", "0"]).is_err());
    assert!(parse_rule(&["deny", "out", "tcp", "from", "1.2.3.4"]).is_err());
    assert!(parse_rule(&["deny", "tcp", "from", "1.2.3.4/33"]).is_err());
}

#[test]
fn log_is_rate_limited() {
    let mut fw = Firewall::default();
    for t in 0..50 { fw.admit(&udp(FAR, 1, ME, 2), t * 10); }
    assert_eq!(fw.log.len(), 1);
    fw.admit(&udp(FAR, 1, ME, 2), 1_000);
    assert_eq!(fw.log.len(), 2);
    assert!(fw.log[1].contains("(49 more since the last line)"), "{}", fw.log[1]);
    assert!(fw.log[0].contains("dropped udp from 93.184.216.34 to port 2"));
}

#[test]
fn flow_words() {
    let mut fw = Firewall::default();
    fw.release(&tcp(ME, 50000, FAR, 80, SYN), 0);
    fw.admit(&tcp(FAR, 80, ME, 50000, SYNACK), 0);
    let (k, f) = fw.flows().next().unwrap();
    assert_eq!(Firewall::flow_words(k, f, 0), "tcp port 50000 -> 93.184.216.34:80 (open), 1 in / 1 out, 1800 s left");
}

#[test]
fn ipv6_inbound_denied_replies_pass() {
    let mut fw = Firewall::default();
    assert!(!fw.admit(&tcp6(FAR6, 4444, ME6, 22, SYN), 0));
    assert!(!fw.admit(&udp6(FAR6, 4444, ME6, 5353), 0));
    assert!(fw.release(&tcp6(ME6, 50000, FAR6, 443, SYN), 1));
    assert!(fw.admit(&tcp6(FAR6, 443, ME6, 50000, SYNACK), 2));
    assert!(!fw.admit(&tcp6(FAR6, 443, ME6, 50001, SYNACK), 2));
    // The same numbers over IPv4 are another connection.
    assert!(!fw.admit(&tcp([32, 1, 13, 184], 443, ME, 50000, SYNACK), 2));
    let (k, _) = fw.flows().next().unwrap();
    assert_eq!(k.raddr, FAR6);
    assert_eq!(Firewall::flow_words(k, fw.flows().next().unwrap().1, 2), "tcp port 50000 -> [2001:db8::99]:443 (open), 1 in / 1 out, 1800 s left");
    fw.listen(Proto::Tcp, 80, true);
    assert!(fw.admit(&tcp6(FAR6, 5000, ME6, 80, SYN), 3), "a listening service takes IPv6 connections too");
}

#[test]
fn ipv6_neighbour_discovery_passes_like_arp() {
    let mut fw = Firewall::default();
    fw.set_policy(true, true);
    fw.add(parse_rule(&["deny", "icmp"]).unwrap());
    // Router solicitation and advertisement, neighbour solicitation and advertisement, MLD reports.
    for ty in [133u8, 134, 135, 136, 143] {
        assert!(fw.admit(&icmp6(GW6, ME6, ty, &[0; 20]), 0), "type {}", ty);
        assert!(fw.release(&icmp6(ME6, GW6, ty, &[0; 20]), 0), "type {}", ty);
    }
    assert_eq!(fw.dropped + fw.blocked, 0);
    // Echo is ICMP like any other: the deny rule covers it.
    assert!(!fw.admit(&icmp6(GW6, ME6, 128, &[0, 7, 0, 1]), 0));
}

#[test]
fn ipv6_echo_and_errors() {
    let mut fw = Firewall::default();
    assert!(fw.release(&icmp6(ME6, GW6, 128, &[0, 9, 0, 1]), 0));
    assert!(fw.admit(&icmp6(GW6, ME6, 129, &[0, 9, 0, 1]), 1));
    assert!(!fw.admit(&icmp6(GW6, ME6, 129, &[0, 8, 0, 1]), 1));
    assert!(!fw.admit(&icmp6(GW6, ME6, 128, &[0, 3, 0, 1]), 1), "an echo request from outside under policy in deny");
    // A port unreachable about a datagram this machine sent; one about another is dropped.
    let out = ip6(17, ME6, FAR6, &[], &udp_hdr(40000, 9));
    assert!(fw.release(&eth6(out.clone()), 2));
    let mut err = vec![0u8; 4];
    err.extend_from_slice(&out[..48]);
    assert!(fw.admit(&icmp6(GW6, ME6, 1, &err), 3));
    let other = ip6(17, ME6, FAR6, &[], &udp_hdr(40001, 9));
    let mut err2 = vec![0u8; 4];
    err2.extend_from_slice(&other[..48]);
    assert!(!fw.admit(&icmp6(GW6, ME6, 1, &err2), 3));
    // Packet too big about a tracked connection passes too (path MTU discovery needs it).
    assert!(fw.admit(&icmp6(GW6, ME6, 2, &err), 3));
}

#[test]
fn ipv6_extension_headers() {
    let mut fw = Firewall::default();
    fw.listen(Proto::Tcp, 80, true);
    let hop = (0u8, vec![0u8; 8]);
    let dest = (60u8, { let mut d = vec![0u8; 16]; d[1] = 1; d });
    let p = eth6(ip6(6, FAR6, ME6, &[hop.clone(), dest.clone()], &tcp_hdr(5000, 80, SYN)));
    let c = classify(&p).unwrap();
    assert_eq!((c.proto, c.sport, c.dport), (Proto::Tcp, Some(5000), Some(80)));
    assert!(fw.admit(&p, 0));
    assert!(!fw.admit(&eth6(ip6(6, FAR6, ME6, &[hop.clone()], &tcp_hdr(5000, 22, SYN))), 0));
    // A first fragment carries the ports; a later one does not and follows its host.
    let frag0 = (44u8, vec![0u8, 0, 0, 0, 0, 0, 0, 1]);
    let c = classify(&eth6(ip6(17, FAR6, ME6, &[frag0], &udp_hdr(53, 40000)))).unwrap();
    assert_eq!(c.dport, Some(40000));
    let frag1 = (44u8, vec![0u8, 0, 0x01, 0x01, 0, 0, 0, 1]);
    let later = eth6(ip6(17, GW6, ME6, &[frag1], &[0; 16]));
    assert!(classify(&later).unwrap().later_fragment);
    assert!(!fw.admit(&later, 0));
    assert!(fw.release(&udp6(ME6, 40000, GW6, 53), 0));
    assert!(fw.admit(&later, 1));
    // A chain longer than the frame: no ports, judged by policy.
    let mut cut = eth6(ip6(6, FAR6, ME6, &[hop, dest], &tcp_hdr(5000, 80, SYN)));
    cut.truncate(14 + 40 + 4);
    let c = classify(&cut).unwrap();
    assert!(c.later_fragment && c.dport.is_none());
    assert!(!fw.admit(&cut, 2));
}

#[test]
fn ipv6_rules() {
    let mut fw = Firewall::default();
    fw.set_policy(false, false);
    // Rules without a network cover both families; rules with an IPv4 network do not cover IPv6.
    fw.add(parse_rule(&["deny", "tcp", "22"]).unwrap());
    assert!(!fw.admit(&tcp6(FAR6, 1, ME6, 22, SYN), 0));
    fw.add(parse_rule(&["deny", "udp", "from", "0.0.0.0/0"]).unwrap());
    assert!(!fw.admit(&udp(FAR, 1, ME, 2), 0));
    assert!(fw.admit(&udp6(FAR6, 1, ME6, 2), 0));
}

#[test]
fn ipv6_malformed_frames_do_not_panic() {
    let mut fw = Firewall::default();
    let out = ip6(17, ME6, FAR6, &[], &udp_hdr(1, 2));
    let mut err = vec![0u8; 4];
    err.extend_from_slice(&out);
    let good = [tcp6(FAR6, 80, ME6, 50000, SYNACK), udp6(GW6, 53, ME6, 40000), icmp6(GW6, ME6, 129, &[0, 1, 0, 1]), icmp6(GW6, ME6, 1, &err),
        eth6(ip6(6, FAR6, ME6, &[(0, vec![0u8; 8]), (44, vec![0u8; 8]), (60, vec![0u8, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])], &tcp_hdr(1, 2, SYN)))];
    for f in &good { for n in 0..=f.len() { fw.admit(&f[..n], 0); fw.release(&f[..n], 0); } }
    let mut x: u32 = 7;
    for f in &good {
        for i in 14..f.len() {
            for _ in 0..8 {
                x ^= x << 13; x ^= x >> 17; x ^= x << 5;
                let mut g = f.clone();
                g[i] = x as u8;
                fw.admit(&g, (x >> 16) as u64);
                fw.release(&g, (x >> 16) as u64);
            }
        }
    }
    // Extension header lengths that point past the frame, and a chain of eight hop-by-hop headers.
    let mut loopy = vec![0x60, 0, 0, 0, 0, 64, 0, 64];
    loopy.extend_from_slice(&FAR6); loopy.extend_from_slice(&ME6);
    for _ in 0..9 { loopy.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0]); }
    assert!(classify(&eth6(loopy)).unwrap().dport.is_none());
}

#[test]
fn ipv6_words() {
    assert_eq!(addr_str(&FAR6), "2001:db8::99");
    assert_eq!(addr_str(&GW6), "fec0::2");
    assert_eq!(addr_str(&ME6), "fec0::5054:ff:fe12:3456");
    assert_eq!(addr_str(&[0; 16]), "::");
    assert_eq!(addr_str(&v4([10, 0, 2, 2])), "10.0.2.2");
    assert_eq!(endpoint_str(&GW6, 53), "[fec0::2]:53");
    let mut one = [0u8; 16]; one[15] = 1;
    assert_eq!(addr_str(&one), "::1");
    let mut mid = [0u8; 16]; mid[1] = 1; mid[15] = 1; mid[6] = 0; mid[7] = 5;
    assert_eq!(addr_str(&mid), "1:0:0:5::1");
}

#[test]
fn a_question_to_the_mdns_group_lets_its_answers_in() {
    let mut fw = Firewall::default();
    let group = [224, 0, 0, 251];
    let (me, printer, other) = ([192, 168, 1, 5], [192, 168, 1, 7], [192, 168, 1, 8]);
    assert!(!fw.admit(&udp(printer, 5353, me, 50000), 0), "nobody asked");
    assert!(fw.release(&udp(me, 50000, group, 5353), 1));
    assert!(fw.admit(&udp(printer, 5353, me, 50000), 5), "an answer");
    assert!(fw.admit(&udp(other, 5353, me, 50000), 6), "another machine's answer");
    assert!(!fw.admit(&udp(other, 5354, me, 50000), 7), "from another port");
    assert!(!fw.admit(&udp(other, 5353, me, 50001), 8), "to another port");
    // Another group's question lets nothing in.
    assert!(fw.release(&udp(me, 50002, [239, 255, 255, 250], 1900), 9));
    assert!(!fw.admit(&udp(other, 1900, me, 50002), 10));
}

#[test]
fn rules_name_networks_of_both_families() {
    let ip = |s: &str| parse_addr(s).unwrap();
    let covers = |words: &str, addr: &str| {
        let r = parse_rule(&words.split(' ').collect::<Vec<_>>()).unwrap();
        // Saved and read back, it is the same rule.
        assert_eq!(parse_rule(&rule_words(&r).split(' ').collect::<Vec<_>>()), Ok(r), "{words}");
        Firewall::matches(&r, Proto::Tcp, Some(80), ip(addr), false)
    };
    for (net, yes, no) in [
        ("2001:db8::/32", "2001:db8:ffff::1", "2001:db9::1"), ("2001:db8::1", "2001:db8::1", "2001:db8::2"), ("fe80::/10", "febf::1", "fec0::1"),
        ("::/0", "2001:db8::1", "10.0.2.2"), ("0.0.0.0/0", "10.0.2.2", "2001:db8::1"), ("10.0.0.0/8", "10.200.0.1", "11.0.0.1"),
        ("10.0.2.2", "10.0.2.2", "10.0.2.3"), ("::ffff:10.0.0.0/104", "10.200.0.1", "11.0.0.1"),
    ] {
        assert!(covers(&format!("deny in tcp from {net}"), yes), "{net}");
        assert!(!covers(&format!("deny in tcp from {net}"), no), "{net}");
        assert!(covers(&format!("allow out any to {net}"), yes), "{net}");
    }
    for bad in ["2001:db8::/129", "10.0.0.0/33", "10.0.0.0/200", "::ffff:10.0.0.0/64", "2001:db8::/", "g::/8", "10.0.0/8"] {
        assert!(parse_rule(&["deny", "in", "tcp", "from", bad]).is_err(), "{bad}");
    }
    assert_eq!(rule_words(&parse_rule(&["deny", "tcp", "22", "from", "10.0.0.0/8"]).unwrap()), "deny in tcp 22 from 10.0.0.0/8");
    assert_eq!(rule_words(&parse_rule(&["deny", "out", "any", "to", "2001:DB8::/32"]).unwrap()), "deny out any to 2001:db8::/32");
}

#[test]
fn endpoints_parse() {
    let v6 = parse_addr("fec0::2").unwrap();
    for (s, want) in [("10.0.2.2", Some((v4([10, 0, 2, 2]), None))), ("10.0.2.2:5353", Some((v4([10, 0, 2, 2]), Some(5353)))), ("fec0::2", Some((v6, None))),
                      ("[fec0::2]", Some((v6, None))), ("[fec0::2]:5353", Some((v6, Some(5353)))), ("[fec0::2]5353", None), ("[fec0::2]:0", None),
                      ("10.0.2.2:", None), ("10.0.2.2:70000", None), ("[10.0.2.2]:53", None), ("", None), ("auto", None)] {
        assert_eq!(parse_endpoint(s), want, "{s}");
    }
}
