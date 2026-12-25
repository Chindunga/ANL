//! Interoperability with boringtun (an independent WireGuard implementation) on either side of the handshake, plus
//! the replay window, damaged messages, keys in base64, the timers, and the configuration file.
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

/// For messages that need no random bytes.
fn unused() -> Fresh { unreachable!("no handshake is answered here") }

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
    /// What boringtun sends for `p` (an initiation without a session).
    fn from_theirs(&mut self, p: &[u8]) -> Vec<u8> {
        let mut buf = vec![0u8; 2048];
        match self.theirs.encapsulate(p, &mut buf) { TunnResult::WriteToNetwork(b) => b.to_vec(), _ => panic!("boringtun did not send") }
    }
    /// An initiation from boringtun, even with a session up.
    fn their_initiation(&mut self) -> Vec<u8> {
        let mut buf = vec![0u8; 2048];
        match self.theirs.format_handshake_initiation(&mut buf, true) { TunnResult::WriteToNetwork(b) => b.to_vec(), _ => panic!("boringtun did not start a handshake") }
    }
    fn receive(&mut self, d: &[u8]) -> Result<(Received, Vec<Vec<u8>>), Error> {
        let f = self.fresh();
        self.ours.receive(d, self.now, || f)
    }
    fn send(&mut self, d: &[u8]) -> Vec<Vec<u8>> {
        let (now, stamp, f) = (self.now, self.stamp(), self.fresh());
        self.ours.send(d, now, stamp, || f)
    }
    fn tick(&mut self) -> Vec<Vec<u8>> {
        let (now, stamp, f) = (self.now, self.stamp(), self.fresh());
        self.ours.tick(now, stamp, || f)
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
        let (got, answer) = self.ours.receive(&net[0], self.now, unused).expect("our side takes boringtun's response");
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
        let (got, _) = p.ours.receive(&d, p.now, unused).unwrap();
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
        assert_eq!(p.ours.receive(&d, p.now, unused), Err(Error::Replay));
        let mut bad = d.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert_eq!(p.ours.receive(&bad, p.now, unused), Err(Error::Auth));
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
    let (_, ans) = p.ours.receive(&net[0], p.now, unused).unwrap();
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
    assert_eq!(p.ours.gave_up, 1);
    assert!(p.ours.pending.is_empty(), "the waiting packet is dropped");
}

#[test]
fn passive_and_persistent_keepalives() {
    let mut p = pair(None);
    let a = p.handshake(b"");
    p.to_theirs(&a[0]);
    let mut buf = vec![0u8; 2048];
    let d = match p.theirs.encapsulate(&ipv4([10, 9, 0, 1], [10, 9, 0, 2], b"hi"), &mut buf) { TunnResult::WriteToNetwork(b) => b.to_vec(), _ => panic!() };
    p.now += 100;
    p.ours.receive(&d, p.now, unused).unwrap();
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
    let mut s = Session::new(true, 1, 2, [0; 32], [0; 32], 0);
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

const A: [u8; 4] = [10, 9, 0, 2];
const B: [u8; 4] = [10, 9, 0, 1];

#[test]
fn the_peer_may_start_the_handshake() {
    for psk in [None, Some([0x77u8; 32])] {
        let mut p = pair(psk);
        let hello = ipv4(B, A, b"from the server first");
        let init = p.from_theirs(&hello);
        assert_eq!(init.len(), INIT_LEN);
        let (got, out) = p.receive(&init).unwrap();
        assert_eq!((got, out.len(), out[0].len()), (Received::Nothing, 1, RESPONSE_LEN));
        // Nothing of ours goes on the session before the peer has used it: a packet waits.
        assert!(!p.ours.established());
        let wait = ipv4(A, B, b"waits for the peer's first message");
        assert!(p.send(&wait).iter().all(|d| d[0] != MSG_DATA));
        // boringtun confirms the session and sends the packet that waited there.
        let (net, _) = p.to_theirs(&out[0]);
        let (mut waiting, mut got) = (Vec::new(), Vec::new());
        for d in &net {
            let (r, out) = p.receive(d).unwrap();
            waiting.extend(out);
            if let Received::Packet(g) = r { got.push(g[..hello.len()].to_vec()); }
        }
        assert!(p.ours.established());
        assert_eq!(got, vec![hello]);
        assert_eq!(waiting.len(), 1);
        assert_eq!(p.to_theirs(&waiting[0]).1, vec![wait]);
        // More both ways.
        for i in 0..3u8 {
            let (x, y) = (ipv4(A, B, &[i; 90]), ipv4(B, A, &[i; 70]));
            let out = p.send(&x);
            assert_eq!(out.len(), 1);
            assert_eq!(p.to_theirs(&out[0]).1, vec![x]);
            let d = p.from_theirs(&y);
            let (Received::Packet(g), _) = p.receive(&d).unwrap() else { panic!("no packet") };
            assert_eq!(&g[..y.len()], &y[..]);
        }
        assert_eq!((p.ours.handshakes, p.ours.answers), (1, 1));
    }
}

#[test]
fn an_initiation_sent_again_or_forged_is_refused() {
    let mut p = pair(None);
    let init = p.their_initiation();
    p.receive(&init).unwrap();
    p.now += 1000;
    assert_eq!(p.receive(&init), Err(Error::Replay), "the same timestamp");
    // Damage anywhere shows.
    std::thread::sleep(std::time::Duration::from_millis(2));
    let next = p.their_initiation();
    for at in [4, 20, 50, 100, 120] {
        p.now += 1000;
        let mut bad = next.clone();
        bad[at] ^= 1;
        assert!(matches!(p.receive(&bad), Err(Error::Auth)), "byte {at}");
    }
    // Another key with a valid mac1: the handshake says who it is, and it is not our peer.
    let mut other = Tunn::new(boringtun::x25519::StaticSecret::from([0x44; 32]), boringtun::x25519::PublicKey::from(public_key(&[0x11; 32])), None, None, 9, None);
    let mut buf = vec![0u8; 2048];
    let TunnResult::WriteToNetwork(d) = other.format_handshake_initiation(&mut buf, true) else { panic!() };
    let d = d.to_vec();
    p.now += 1000;
    assert_eq!(p.receive(&d), Err(Error::Unknown));
    // The genuine one still works after all that, but not two within a moment.
    p.now += 1000;
    assert_eq!(p.receive(&next).unwrap().1.len(), 1);
    std::thread::sleep(std::time::Duration::from_millis(2));
    let soon = p.their_initiation();
    assert_eq!(p.receive(&soon), Err(Error::Replay));
}

#[test]
fn a_handshake_the_peer_starts_replaces_the_session() {
    let mut p = pair(None);
    let a = p.handshake(b"");
    p.to_theirs(&a[0]);
    p.now += 30_000;
    let init = p.their_initiation();
    let (_, out) = p.receive(&init).unwrap();
    // Our old session goes on until the peer uses the new one.
    let x = ipv4(A, B, b"on the old session");
    let d = p.send(&x);
    assert_eq!(p.to_theirs(&d[0]).1, vec![x]);
    let (net, _) = p.to_theirs(&out[0]);
    p.receive(&net[0]).unwrap();
    assert_eq!(p.ours.status(p.now), Some((0, 0)), "a fresh session");
    let x = ipv4(A, B, b"on the new session");
    let d = p.send(&x);
    assert_eq!(d.len(), 1);
    assert_eq!(p.to_theirs(&d[0]).1, vec![x]);
    // The side that answered does not renew the session; the peer does.
    p.now += REKEY_AFTER_MS;
    assert_eq!(p.send(&ipv4(A, B, b"late")).len(), 1);
}

#[test]
fn a_busy_peers_cookie_is_used() {
    let mut p = pair(None);
    let b = boringtun::x25519::PublicKey::from(public_key(&[0x22; 32]));
    // Always under load: only an initiation with a cookie gets an answer.
    let busy = std::sync::Arc::new(boringtun::noise::rate_limiter::RateLimiter::new(&b, 0));
    p.theirs = Tunn::new(boringtun::x25519::StaticSecret::from([0x22; 32]), boringtun::x25519::PublicKey::from(public_key(&[0x11; 32])), None, None, 7, Some(busy));
    let from = Some(std::net::IpAddr::from([192, 0, 2, 7]));
    let mut buf = vec![0u8; 2048];
    let first = p.send(b"waiting").remove(0);
    let TunnResult::WriteToNetwork(cookie) = p.theirs.decapsulate(from, &first, &mut buf) else { panic!("no cookie") };
    let cookie = cookie.to_vec();
    assert_eq!((cookie[0], cookie.len()), (MSG_COOKIE, COOKIE_LEN));
    let mut bad = cookie.clone();
    bad[40] ^= 1;
    assert_eq!(p.receive(&bad), Err(Error::Auth));
    assert_eq!(p.receive(&cookie), Ok((Received::Nothing, vec![])));
    assert!(p.tick().is_empty(), "the next try waits for its time");
    p.now += REKEY_TIMEOUT_MS;
    let again = p.tick().remove(0);
    assert_ne!(again[132..], [0; 16]);
    let TunnResult::WriteToNetwork(r) = p.theirs.decapsulate(from, &again, &mut buf) else { panic!("the cookie was not taken") };
    let r = r.to_vec();
    assert_eq!(r.len(), RESPONSE_LEN);
    p.receive(&r).unwrap();
    assert!(p.ours.established());
}

#[test]
fn a_silent_peer_gets_a_new_handshake() {
    let mut p = pair(None);
    let a = p.handshake(b"");
    p.to_theirs(&a[0]);
    // The peer restarts and knows nothing of the session.
    p.theirs = pair(None).theirs;
    p.now += 1000;
    assert_eq!(p.send(&ipv4(A, B, b"anyone?")).len(), 1);
    p.now += SILENT_MS - 1;
    assert!(p.tick().is_empty());
    p.now += 1;
    let out = p.tick();
    assert_eq!((out.len(), out[0].len()), (1, INIT_LEN));
    let (net, _) = p.to_theirs(&out[0]);
    p.receive(&net[0]).unwrap();
    let x = ipv4(A, B, b"there you are");
    let d = p.send(&x);
    assert_eq!(p.to_theirs(&d[0]).1, vec![x]);
}

#[test]
fn a_download_renews_its_session() {
    let mut p = pair(None);
    let a = p.handshake(b"");
    p.to_theirs(&a[0]);
    p.now += REJECT_AFTER_MS - SILENT_MS;
    let d = p.from_theirs(&ipv4(B, A, b"still coming"));
    p.receive(&d).unwrap();
    let out = p.tick();
    assert_eq!((out.len(), out[0].len()), (1, INIT_LEN));
    assert!(p.tick().is_empty(), "one is enough");
}

#[test]
fn packets_wait_for_the_handshake_in_order() {
    let mut p = pair(None);
    let mut out = Vec::new();
    for i in 0..PENDING_MAX as u8 + 2 { out.extend(p.send(&ipv4(A, B, &[i; 20]))); }
    assert_eq!(out.len(), 1, "one initiation for all of them");
    let (net, _) = p.to_theirs(&out[0]);
    let (_, all) = p.receive(&net[0]).unwrap();
    let got: Vec<u8> = all.iter().map(|d| p.to_theirs(d).1[0][20]).collect();
    assert_eq!(got, (2..PENDING_MAX as u8 + 2).collect::<Vec<_>>(), "the newest, in order");
}

#[test]
fn wg_quick_configuration() {
    let priv_b64 = key_to_base64(&[0x11; 32]);
    let pub_b64 = key_to_base64(&public_key(&[0x22; 32]));
    let text = std::format!("# tunnel to the lab\n[Interface]\nPrivateKey = {priv_b64}\nAddress = 10.9.0.2/24\n\n[Peer]\nPublicKey = {pub_b64}\nEndpoint = 10.0.2.2:51820\nAllowedIPs = 10.9.0.0/24, 192.168.50.0/24\nPersistentKeepalive = 25\n");
    let c = parse_conf(&text).unwrap();
    assert_eq!(c.private, [0x11; 32]);
    assert_eq!(c.addresses, vec![(v4([10, 9, 0, 2]), 120)]);
    assert_eq!(c.endpoint, (Host::Addr(v4([10, 0, 2, 2])), 51820));
    assert_eq!(c.allowed, vec![(v4([10, 9, 0, 0]), 120), (v4([192, 168, 50, 0]), 120)]);
    assert_eq!((c.keepalive_s, c.psk, c.mtu, c.listen_port, c.dns.len()), (25, [0; 32], None, None, 0));
    assert!(!std::format!("{c:?}").contains("17, 17"), "a debug line does not show the keys");
    // Errors name the line and the key, never the value.
    let err = |from: &str, to: &str| parse_conf(&text.replace(from, to)).unwrap_err();
    assert_eq!(err("Address = 10.9.0.2/24", "Address = 10.9.0.2"), "line 4: Address is not an address with a prefix length");
    let e = err(&priv_b64, "c2VjcmV0");
    assert!(e.starts_with("line 3: PrivateKey") && !e.contains("c2VjcmV0"), "{e}");
    assert_eq!(parse_conf(&std::format!("{text}DNS = 1.1.1.1\n")).unwrap_err(), "line 11: DNS is not supported in this section");
    assert_eq!(parse_conf(&std::format!("{text}[Peer]\n")).unwrap_err(), "line 11: only one [Peer] is supported");
    assert_eq!(err("[Peer]", "PostUp = something\n[Peer]"), "line 6: PostUp is not supported in this section");
    assert_eq!(parse_conf("[Interface]\n").unwrap_err(), "missing [Interface] PrivateKey");
    for bad in ["10.0.2.2", "10.0.2.2:0", "10.0.2:51820", "1.2.3.256:51820", "fd00::1:51820", "[fd00::1]", "[10.0.2.2]:51820", "ho st:51820", ":51820"] {
        assert_eq!(err("10.0.2.2:51820", bad), "line 8: Endpoint is not an address or a name, and a port", "{bad}");
    }
}

#[test]
fn a_provider_style_configuration() {
    let (a, b) = (key_to_base64(&[0x11; 32]), key_to_base64(&public_key(&[0x22; 32])));
    let text = std::format!("[Interface]\nPrivateKey = {a}\nAddress = 10.2.0.2/32, fd00:2::2/128\nDNS = 10.2.0.1, fd00:2::1\nMTU = 1380\nListenPort = 51820\n[Peer]\nPublicKey = {b}\nPresharedKey = {b}\nAllowedIPs = 0.0.0.0/0, ::/0\nEndpoint = vpn.example.net:443\n");
    let c = parse_conf(&text).unwrap();
    let six = |s: &str| addr(s).unwrap();
    assert_eq!(c.addresses, vec![(v4([10, 2, 0, 2]), 128), (six("fd00:2::2"), 128)]);
    assert_eq!(c.dns, vec![v4([10, 2, 0, 1]), six("fd00:2::1")]);
    assert_eq!((c.mtu, c.listen_port), (Some(1380), Some(51820)));
    assert_eq!(c.endpoint, (Host::Name("vpn.example.net".into()), 443));
    assert_eq!(c.allowed, vec![(v4([0; 4]), 96), ([0; 16], 0)]);
    let six_ep = parse_conf(&text.replace("vpn.example.net:443", "[2001:db8::7]:443")).unwrap();
    assert_eq!(six_ep.endpoint, (Host::Addr(six("2001:db8::7")), 443));
    for (from, to, why) in [("1380", "9000", "line 5: MTU is not a size from 1280 to 1420"), ("51820", "0", "line 6: ListenPort is not a port"),
        ("10.2.0.1, fd00:2::1", "corp.example", "line 4: DNS is not a list of resolvers' addresses"), ("10.2.0.2/32", "10.2.0.2/33", "line 3: Address is not an address with a prefix length"),
        ("fd00:2::2/128", "ff02::1/128", "line 3: Address is not an address with a prefix length"), ("::/0", "::/129", "line 10: AllowedIPs is not a list of networks"),
        ("10.2.0.1, fd00:2::1", "10.2.0.1, 10.2.0.3, 10.2.0.4, 10.2.0.5", "line 4: more than 3 in DNS")] {
        assert_eq!(parse_conf(&text.replacen(from, to, 1)).unwrap_err(), why);
    }
}

#[test]
fn which_destinations_go_through_the_tunnel() {
    let n = |s: &str| { let (a, l) = s.split_once('/').unwrap(); let a = addr(a).unwrap(); let l: u8 = l.parse().unwrap(); (a, if is_v4(&a) { l + 96 } else { l }) };
    let nets = |s: &str| s.split_whitespace().map(n).collect::<Vec<Net>>();
    let via = |dst: &str, allowed: &str, links: &str| through(&addr(dst).unwrap(), &nets(allowed), &nets(links));
    // Only what is allowed.
    assert!(via("10.9.0.1", "10.9.0.0/24", "192.168.1.0/24"));
    assert!(!via("10.9.1.1", "10.9.0.0/24", "192.168.1.0/24"));
    assert!(!via("fd00:2::1", "10.9.0.0/24 0.0.0.0/0", ""), "IPv4 networks carry no IPv6");
    // Everything, but for the link's own private network and what only means something there.
    let all = "0.0.0.0/0 ::/0";
    let home = "192.168.1.0/24 fd12::/64 2001:db8:1::/64";
    for (d, t) in [("93.184.216.34", true), ("192.168.1.20", false), ("192.168.2.20", true), ("169.254.1.1", false), ("224.0.0.251", false), ("255.255.255.255", false),
        ("127.0.0.1", false), ("2001:db8:7::1", true), ("fd12::20", false), ("fe80::1", false), ("ff02::fb", false), ("2001:db8:1::20", true)] {
        assert_eq!(via(d, all, home), t, "{d}");
    }
    // A longer network wins over the link's; an equal one does not.
    assert!(via("192.168.1.20", "192.168.1.20/32", home));
    assert!(!via("192.168.1.20", "192.168.1.0/24", home));
    // A network that calls public addresses its own does not get the traffic to them.
    assert!(via("93.184.216.34", all, "93.184.0.0/16"));
    assert!(via("8.8.8.8", all, "0.0.0.0/1"));
}

#[test]
fn packets_by_their_headers() {
    let p = ipv4(A, B, b"padded");
    let mut padded = p.clone();
    padded.resize(32, 0);
    assert_eq!(packet(&padded), Some(Packet { len: 26, src: v4(A), dst: v4(B) }));
    assert_eq!(packet(&p[..25]), None, "cut short");
    assert_eq!(packet(&[]), None);
    let (a, b) = (addr("fd09::2").unwrap(), addr("fd09::1").unwrap());
    let mut six = vec![0x60, 0, 0, 0, 0, 4, 58, 64];
    six.extend_from_slice(&a);
    six.extend_from_slice(&b);
    six.extend_from_slice(&[128, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(packet(&six), Some(Packet { len: 44, src: a, dst: b }));
    six[8..24].copy_from_slice(&v4([1, 2, 3, 4]));
    assert_eq!(packet(&six), None, "IPv4 in an IPv6 header");
}
