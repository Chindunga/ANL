//! Interoperability with boringtun (an independent WireGuard implementation) as the responder, plus the replay
//! window, damaged messages, keys in base64 and the timers.
extern crate std;
use super::*;
use alloc::vec;
use boringtun::noise::{Tunn, TunnResult};

fn ipv4(src: [u8; 4], dst: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let len = 20 + payload.len();
    let mut p = vec![0x45, 0, (len >> 8) as u8, len as u8, 0, 0, 0x40, 0, 64, 17, 0, 0];
    p.extend_from_slice(&src);
    p.extend_from_slice(&dst);
    let sum = p.chunks(2).fold(0u32, |a, w| a + u16::from_be_bytes([w[0], w[1]]) as u32);
    let sum = !(((sum & 0xffff) + (sum >> 16)) as u16);
    p[10..12].copy_from_slice(&sum.to_be_bytes());
    p.extend_from_slice(payload);
    p
}

struct Pair { ours: Tunnel, theirs: Tunn, now: u64, seq: u32 }
fn pair(psk: Option<[u8; 32]>) -> Pair {
    let (a, b) = ([0x11u8; 32], [0x22u8; 32]);
    let cfg = Config { private: a, peer_public: public_key(&b), psk: psk.unwrap_or([0; 32]), keepalive_s: 0 };
    let theirs = Tunn::new(boringtun::x25519::StaticSecret::from(b), boringtun::x25519::PublicKey::from(public_key(&a)), psk, None, 7, None);
    Pair { ours: Tunnel::new(cfg, 0x1234), theirs, now: 1_000, seq: 0 }
}
impl Pair {
    fn fresh(&mut self) -> Fresh { self.seq += 1; Fresh { ephemeral: [self.seq as u8 ^ 0x5a; 32], index: self.seq } }
    fn stamp(&self) -> (u64, u32) { (1_765_000_000 + self.now / 1000, (self.now % 1000) as u32 * 1_000_000) }
    /// Datagrams to boringtun: what it answers to the network, and IP packets it delivered.
    fn to_theirs(&mut self, d: &[u8]) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
        let (mut net, mut tun) = (Vec::new(), Vec::new());
        let mut buf = vec![0u8; 2048];
        let mut input = d.to_vec();
        loop {
            match self.theirs.decapsulate(None, &input, &mut buf) {
                TunnResult::WriteToNetwork(b) => { net.push(b.to_vec()); input.clear(); }
                TunnResult::WriteToTunnelV4(b, _) => { tun.push(b.to_vec()); break; }
                TunnResult::Done => break,
                TunnResult::Err(e) => panic!("boringtun refused our message: {e:?}"),
                TunnResult::WriteToTunnelV6(..) => unreachable!(),
            }
        }
        (net, tun)
    }
    fn handshake(&mut self, first: &[u8]) -> Vec<Vec<u8>> {
        let (now, stamp) = (self.now, self.stamp());
        let f = self.fresh();
        let out = self.ours.send(first, now, stamp, || f);
        assert_eq!(out.len(), 1, "no session: only the initiation goes");
        assert_eq!(out[0].len(), INIT_LEN);
        let (net, tun) = self.to_theirs(&out[0]);
        assert!(tun.is_empty());
        assert_eq!(net.len(), 1);
        assert_eq!(net[0].len(), RESPONSE_LEN);
        let (got, answer) = self.ours.receive(&net[0], self.now).expect("our side takes boringtun's response");
        assert_eq!(got, Received::Nothing);
        assert!(self.ours.established());
        answer
    }
}

#[test]
fn handshake_and_data_both_ways_with_boringtun() {
    for psk in [None, Some([0x77u8; 32])] {
        let mut p = pair(psk);
        let ping = ipv4([10, 9, 0, 2], [10, 9, 0, 1], b"hello through the tunnel");
        // The waiting packet goes right after the response, and it confirms the session to the responder.
        let answer = p.handshake(&ping);
        assert_eq!(answer.len(), 1);
        let (_, tun) = p.to_theirs(&answer[0]);
        assert_eq!(tun, vec![ping.clone()], "boringtun delivered the packet that waited for the handshake");
        // Their packets to us.
        let reply = ipv4([10, 9, 0, 1], [10, 9, 0, 2], b"and back again, a little longer than one block");
        let mut buf = vec![0u8; 2048];
        let d = match p.theirs.encapsulate(&reply, &mut buf) { TunnResult::WriteToNetwork(b) => b.to_vec(), _ => panic!("boringtun did not send") };
        let (got, _) = p.ours.receive(&d, p.now).unwrap();
        let Received::Packet(got) = got else { panic!("no packet") };
        assert_eq!(&got[..reply.len()], &reply[..]);
        // Ours to them on the session.
        for i in 0..5u8 {
            let q = ipv4([10, 9, 0, 2], [10, 9, 0, 1], &[i; 100]);
            let (now, st) = (p.now, p.stamp());
            let out = p.ours.send(&q, now, st, || unreachable!("no handshake needed"));
            assert_eq!(out.len(), 1);
            assert_eq!(p.to_theirs(&out[0]).1, vec![q]);
        }
        // Replays and damage are refused.
        assert_eq!(p.ours.receive(&d, p.now), Err(Error::Replay));
        let mut bad = d.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert_eq!(p.ours.receive(&bad, p.now), Err(Error::Auth));
    }
}

#[test]
fn a_wrong_peer_key_never_completes() {
    let mut p = pair(None);
    p.ours = Tunnel::new(Config { private: [0x11; 32], peer_public: public_key(&[0x33; 32]), psk: [0; 32], keepalive_s: 0 }, 1);
    let f = p.fresh();
    let init = p.ours.send(b"x", 0, (1_765_000_000, 0), || f);
    let mut buf = vec![0u8; 2048];
    assert!(matches!(p.theirs.decapsulate(None, &init[0], &mut buf), TunnResult::Err(_)), "boringtun refuses an initiation not meant for it");
}

#[test]
fn rekey_after_two_minutes_and_expiry_after_three() {
    let mut p = pair(None);
    let a = p.handshake(b"");
    p.to_theirs(&a[0]);
    p.now += REKEY_AFTER_MS;
    let (now, st) = (p.now, p.stamp());
    let f = p.fresh();
    let out = p.ours.send(&ipv4([10, 9, 0, 2], [10, 9, 0, 1], b"late"), now, st, || f);
    assert_eq!(out.len(), 2, "data on the old session and a new initiation");
    assert_eq!(out[1].len(), INIT_LEN);
    let (net, tun) = p.to_theirs(&out[0]);
    assert_eq!(tun.len(), 1);
    assert!(net.is_empty());
    let (net, _) = p.to_theirs(&out[1]);
    let (_, ans) = p.ours.receive(&net[0], p.now).unwrap();
    assert_eq!(ans.len(), 1, "a keepalive confirms the new session");
    p.to_theirs(&ans[0]);
    p.now += REJECT_AFTER_MS;
    let (now, st) = (p.now, p.stamp());
    assert!(p.ours.tick(now, st, || Fresh { ephemeral: [9; 32], index: 9 }).is_empty());
    assert!(!p.ours.established(), "sessions expire after three minutes");
}

#[test]
fn retries_every_five_seconds_then_gives_up() {
    let mut p = pair(None);
    let f = p.fresh();
    assert_eq!(p.ours.send(b"waiting", 0, (1_765_000_000, 0), || f).len(), 1);
    let mut sent = 1;
    let mut t = 0;
    while t < REKEY_ATTEMPT_MS + 10_000 {
        t += 500;
        sent += p.ours.tick(t, (1_765_000_000 + t / 1000, 0), || Fresh { ephemeral: [t as u8; 32], index: t as u32 }).len();
    }
    assert_eq!(sent, 18, "one initiation every 5 s for 90 s");
    assert!(p.ours.pending.is_none(), "the waiting packet is dropped");
}

#[test]
fn passive_and_persistent_keepalives() {
    let mut p = pair(None);
    let a = p.handshake(b"");
    p.to_theirs(&a[0]);
    let mut buf = vec![0u8; 2048];
    let d = match p.theirs.encapsulate(&ipv4([10, 9, 0, 1], [10, 9, 0, 2], b"hi"), &mut buf) { TunnResult::WriteToNetwork(b) => b.to_vec(), _ => panic!() };
    p.now += 100;
    p.ours.receive(&d, p.now).unwrap();
    p.now += KEEPALIVE_MS;
    let (now, st) = (p.now, p.stamp());
    let out = p.ours.tick(now, st, || unreachable!());
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].len(), DATA_HEADER + TAG, "an empty data message");
    assert_eq!(p.to_theirs(&out[0]), (vec![], vec![]));
    let (now, st) = (p.now + 1000, p.stamp());
    assert!(p.ours.tick(now, st, || unreachable!()).is_empty(), "nothing new came in");
}

#[test]
fn replay_window_edges() {
    let mut s = Session { sender: 1, receiver: 2, send: [0; 32], recv: [0; 32], counter: 0, window: [0; (WINDOW / 64) as usize], top: 0, seen_any: false, born: 0 };
    assert!(s.accept(0));
    assert!(!s.accept(0));
    assert!(s.accept(5));
    assert!(s.accept(3), "late but inside the window");
    assert!(!s.accept(3));
    assert!(s.accept(5000));
    assert!(!s.accept(5000 - WINDOW), "too old");
    assert!(s.accept(5000 - WINDOW + 1));
    assert!(s.accept(5001));
    assert!(!s.accept(REJECT_AFTER_MESSAGES));
}

#[test]
fn keys_in_base64_like_wg() {
    let k = [0xA5u8; 32];
    let b = key_to_base64(&k);
    assert_eq!(b.len(), 44);
    assert_eq!(key_from_base64(&b), Some(k));
    // `wg genkey | wg pubkey` style: the RFC 7748 test vector (Alice).
    let alice = key_from_base64("dwdtCnMYpX08FsFyUbJmRd9ML4frwJkqsXf7pR25LCo=").unwrap();
    assert_eq!(key_to_base64(&public_key(&alice)), "hSDwCYkwp1R0i33ctD73Wg2/Og0mOBr066SpjqqbTmo=");
    assert_eq!(key_from_base64("short="), None);
    assert_eq!(key_from_base64("dwdtCnMYpX08FsFyUbJmRd9ML4frwJkqsXf7pR25LC!="), None);
}

#[test]
fn wg_quick_configuration() {
    let priv_b64 = key_to_base64(&[0x11; 32]);
    let pub_b64 = key_to_base64(&public_key(&[0x22; 32]));
    let text = std::format!("# tunnel to the lab\n[Interface]\nPrivateKey = {priv_b64}\nAddress = 10.9.0.2/24\n\n[Peer]\nPublicKey = {pub_b64}\nEndpoint = 10.0.2.2:51820\nAllowedIPs = 10.9.0.0/24, 192.168.50.0/24\nPersistentKeepalive = 25\n");
    let c = parse_conf(&text).unwrap();
    assert_eq!(c.private, [0x11; 32]);
    assert_eq!(c.address, ([10, 9, 0, 2], 24));
    assert_eq!(c.endpoint, ([10, 0, 2, 2], 51820));
    assert_eq!(c.allowed, vec![([10, 9, 0, 0], 24), ([192, 168, 50, 0], 24)]);
    assert_eq!((c.keepalive_s, c.psk), (25, [0; 32]));
    assert!(in_net([10, 9, 0, 1], c.allowed[0]) && !in_net([10, 9, 1, 1], c.allowed[0]) && in_net([1, 2, 3, 4], ([0; 4], 0)));
    // Errors name the line and the key, never the value.
    let e = parse_conf(&text.replace("Address = 10.9.0.2/24", "Address = 10.9.0.2")).unwrap_err();
    assert_eq!(e, "line 4: Address is not an IPv4 address with a prefix length");
    let e = parse_conf(&text.replace(&priv_b64, "c2VjcmV0")).unwrap_err();
    assert!(e.starts_with("line 3: PrivateKey") && !e.contains("c2VjcmV0"), "{e}");
    assert_eq!(parse_conf(&std::format!("{text}DNS = 1.1.1.1\n")).unwrap_err(), "line 11: DNS is not supported in this section");
    assert_eq!(parse_conf(&std::format!("{text}[Peer]\n")).unwrap_err(), "line 11: only one [Peer] is supported");
    assert_eq!(parse_conf("[Interface]\n").unwrap_err(), "missing [Interface] PrivateKey");
}
