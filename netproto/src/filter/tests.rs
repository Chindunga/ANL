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
    let mut v6 = vec![0xff; 12];
    v6.extend_from_slice(&[0x86, 0xdd]);
    v6.extend_from_slice(&[0x60; 60]);
    assert!(fw.admit(&v6, 0));
    assert_eq!(fw.passed, 2);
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
    assert_eq!((k.proto, k.lport, k.raddr, k.rport), (Proto::Tcp, 50000, FAR, 80));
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
    assert!(fw.release(&udp([0; 4], 68, BROADCAST, 67), 0));
    assert!(fw.admit(&udp(GW, 67, BROADCAST, 68), 5), "an offer to the broadcast address");
    assert!(fw.admit(&udp(GW, 67, ME, 68), 6), "an offer to the address it offers");
    assert!(!fw.admit(&udp(GW, 67, ME, 69), 7));
    assert!(fw.flows().any(|(k, _)| k.raddr == GW && k.lport == 68), "the server who answered is tracked");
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
