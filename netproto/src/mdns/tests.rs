use super::*;
use alloc::string::ToString;
use alloc::vec;

/// Machines on one link: every packet to the group comes to all others, one to an address to who has it.
struct Link { hosts: Vec<Host>, now: u64, log: Vec<(u64, usize, Out)> }

fn ip(n: u8) -> Addr { v4([10, 0, 2, n]) }

impl Link {
    fn new(n: usize) -> Link { Link { hosts: (0..n).map(|i| Host::new(77 + 1000 * i as u64)).collect(), now: 0, log: Vec::new() } }
    fn run(&mut self, ms: u64) {
        let end = self.now + ms;
        while self.now < end {
            for i in 0..self.hosts.len() {
                while self.hosts[i].wake().is_some_and(|t| t <= self.now) {
                    let Some(o) = self.hosts[i].next(self.now) else { break };
                    self.deliver(i, &o);
                    self.log.push((self.now, i, o));
                }
            }
            self.now += 10;
        }
    }
    fn deliver(&mut self, from: usize, o: &Out) {
        let a = self.hosts[from].addrs.first().copied().unwrap_or(ip(250));
        for i in 0..self.hosts.len() {
            if i != from && o.to.is_none_or(|(to, p)| p == PORT && self.hosts[i].addrs.contains(&to)) { self.hosts[i].take(&o.packet, a, PORT, self.now); }
        }
    }
    fn names(&self) -> Vec<String> { self.hosts.iter().map(|h| if h.known() { h.name() } else { "-".to_string() }).collect() }
}

fn settled(name: &str, addrs: &[Addr]) -> (Link, Vec<Event>) {
    let mut l = Link::new(1);
    l.hosts[0].set(name, addrs, 0);
    l.run(3000);
    let e = core::iter::from_fn(|| l.hosts[0].event()).collect();
    (l, e)
}

#[test]
fn a_free_name_is_asked_for_and_then_said() {
    let (l, events) = settled("aurora", &[ip(15)]);
    assert_eq!((l.hosts[0].state(), events), (State::Settled, vec![Event::Named("aurora.local".into())]));
    let sent: Vec<&Vec<u8>> = l.log.iter().map(|x| &x.2.packet).collect();
    assert!(l.log.iter().all(|x| x.2.to.is_none()) && sent.len() == 5);
    // The bytes of RFC 6762 §8.1: a query for ANY that wants the answer for itself, with the address as authority.
    let mut probe = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0];
    probe.extend_from_slice(b"\x06aurora\x05local\0\x00\xff\x80\x01\x06aurora\x05local\0\x00\x01\x00\x01\0\0\0\x78\0\x04\x0a\0\x02\x0f");
    assert_eq!(sent[..3], [&probe, &probe, &probe]);
    let mut said = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 1];
    said.extend_from_slice(b"\x06aurora\x05local\0\x00\x01\x80\x01\0\0\0\x78\0\x04\x0a\0\x02\x0f");
    // Only IPv4: NSEC with type 1 in the map.
    said.extend_from_slice(b"\x06aurora\x05local\0\x00\x2f\x80\x01\0\0\0\x78\0\x11\x06aurora\x05local\0\0\x01\x40");
    assert_eq!(sent[3..], [&said, &said]);
    // A quarter of a second between the questions, a second between the announcements.
    let t: Vec<u64> = l.log.iter().map(|x| x.0).collect();
    assert!(t[0] < 260 && t[1] - t[0] >= 250 && t[2] - t[1] >= 250 && t[3] - t[2] >= 250 && t[4] - t[3] >= 1000, "{t:?}");
}

#[test]
fn a_name_somebody_has_is_not_taken() {
    let mut l = Link::new(3);
    l.hosts[0].set("aurora", &[ip(1)], 0);
    l.run(3000);
    l.hosts[1].set("Aurora", &[ip(2)], l.now);
    l.run(3000);
    l.hosts[2].set("aurora", &[ip(3)], l.now);
    l.run(5000);
    assert_eq!(l.names(), ["aurora.local", "Aurora-2.local", "aurora-3.local"]);
    assert_eq!(core::iter::from_fn(|| l.hosts[1].event()).collect::<Vec<_>>(), [Event::Taken("Aurora.local".into()), Event::Named("Aurora-2.local".into())]);
    // The first goes: its name is free at once for a machine that asks again.
    let bye = l.hosts[0].leave().unwrap();
    assert_eq!(addresses(&bye.packet, 0, "aurora.local", false), None);
    assert!(l.hosts[0].leave().is_none());
    l.hosts[1].moved(l.now);
    l.run(3000);
    assert_eq!(l.names(), ["-", "Aurora.local", "aurora-3.local"]);
}

#[test]
fn of_two_that_ask_together_one_has_it() {
    for (a, b, winner) in [(1, 2, 1), (9, 3, 0)] {
        let mut l = Link::new(2);
        l.hosts[0].set("twin", &[ip(a)], 0);
        l.hosts[1].set("twin", &[ip(b)], 0);
        // At the very same moment.
        l.hosts[1].at = l.hosts[0].at;
        l.run(8000);
        let mut want = ["twin-2.local", "twin-2.local"];
        want[winner] = "twin.local";
        assert_eq!(l.names(), want);
    }
}

#[test]
fn who_asks_gets_the_addresses() {
    let six: Addr = [0xfd, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x15];
    let (mut l, _) = settled("aurora", &[ip(15), six]);
    let h = &mut l.hosts[0];
    let mut now = 100_000;
    // From an ordinary port: straight back, with the id and the question, for 10 s, without "forget the rest".
    h.take(&question(0x1234, "AURORA.local"), ip(9), 40000, now);
    let o = h.next(now).unwrap();
    assert_eq!(o.to, Some((ip(9), 40000)));
    assert_eq!((addresses(&o.packet, 0x1234, "aurora.local", false), addresses(&o.packet, 0x1234, "aurora.local", true)), (Some((vec![ip(15)], 10)), Some((vec![six], 10))));
    let m = read(&o.packet).unwrap();
    assert!(m.questions.len() == 2 && m.answers.iter().all(|r| r.ttl == 10 && r.class == IN) && m.more.is_empty());
    assert!(h.next(now).is_none());
    // Another responder's question goes to everyone, once in a second.
    let q = question(0, "aurora.local");
    for (dt, answered) in [(0, true), (10, false), (980, false), (20, true)] {
        now += dt;
        h.take(&q, ip(9), PORT, now);
        assert_eq!(h.next(now).map(|o| o.to), answered.then_some(None), "{dt}");
    }
    // One that wants the answer for itself, while the others heard it lately; and one that knows it already.
    let mut unicast = q.clone();
    let n = unicast.len();
    unicast[n - 2] = 0x80;
    unicast[n / 2 + 4] = 0x80;
    h.take(&unicast, ip(9), PORT, now + 2000);
    assert_eq!(h.next(now + 2000).unwrap().to, Some((ip(9), PORT)));
    let mut knows = q.clone();
    knows[7] = 2;
    for a in [ip(15), six] { Host { addrs: vec![], ..host_like("aurora") }.address_record(&mut knows, &a, 100, false); }
    h.take(&knows, ip(9), PORT, now + 4000);
    assert!(h.next(now + 4000).is_none());
    // Other names, kinds and classes are nobody's business here.
    for (name, kind, class) in [("aurora2.local", A, IN), ("aurora.example", A, IN), ("aurora.local", 12, IN), ("aurora.local", A, 3)] {
        let mut b = head(1, 0, [1, 0, 0, 0]);
        Name::of(name).write(&mut b);
        b.extend_from_slice(&kind.to_be_bytes());
        b.extend_from_slice(&class.to_be_bytes());
        h.take(&b, ip(9), 40000, now + 9000);
        assert!(h.next(now + 9000).is_none(), "{name} {kind}");
    }
}

fn host_like(name: &str) -> Host { let mut h = Host::new(1); h.asked = name.into(); h }

/// An answer that says `name` has the address `a`.
fn claim(name: &str, a: Addr) -> Vec<u8> {
    let mut h = host_like(name);
    h.addrs = vec![a];
    h.records(0, 120, &[], true)
}

#[test]
fn a_name_that_is_taken_away_is_asked_for_again() {
    let (mut l, _) = settled("aurora", &[ip(15)]);
    let h = &mut l.hosts[0];
    // What is not from the port of multicast DNS, or says the same as this machine, or is a goodbye, changes nothing.
    h.take(&claim("aurora", ip(66)), ip(66), 40000, 5000);
    h.take(&claim("aurora", ip(15)), ip(66), PORT, 5000);
    let bye = { let mut o = host_like("aurora"); o.addrs = vec![ip(66)]; o.records(0, 0, &[], true) };
    h.take(&bye, ip(66), PORT, 5000);
    assert_eq!(h.state(), State::Settled);
    h.take(&claim("aurora", ip(66)), ip(66), PORT, 5000);
    assert_eq!(h.state(), State::Probing);
    // Nobody answers for it: it stays.
    l.now = 5000;
    l.run(3000);
    assert_eq!(l.names(), ["aurora.local"]);
    // Somebody does.
    let now = l.now;
    l.hosts[0].take(&claim("aurora", ip(66)), ip(66), PORT, now);
    l.hosts[0].take(&claim("aurora", ip(66)), ip(66), PORT, now);
    l.run(3000);
    assert_eq!(l.names(), ["aurora-2.local"]);
}

#[test]
fn one_who_has_every_name_slows_it_down() {
    let mut h = Host::new(5);
    h.set("aurora", &[ip(15)], 0);
    let (mut now, mut tried) = (0, 0);
    while now < 120_000 {
        while let Some(o) = h.next(now) {
            if h.state() == State::Probing { tried += 1; let name = h.name(); assert_eq!(read(&o.packet).unwrap().questions[0].name, Name::of(&name)); h.take(&claim(name.strip_suffix(".local").unwrap(), ip(66)), ip(66), PORT, now); }
        }
        now += 50;
    }
    assert!((30..60).contains(&tried) && !h.known(), "{tried}");
}

#[test]
fn another_name_or_address() {
    let (mut l, _) = settled("aurora", &[ip(15)]);
    // Another address is said, without asking for the name again.
    let now = l.now;
    l.hosts[0].set("aurora", &[ip(16)], now);
    l.log.clear();
    l.run(3000);
    assert_eq!(l.log.len(), 2);
    assert_eq!(addresses(&l.log[0].2.packet, 0, "aurora.local", false), Some((vec![ip(16)], 120)));
    // Another name: goodbye to the old one first.
    let now = l.now;
    l.hosts[0].set("den", &[ip(16)], now);
    let bye = l.hosts[0].next(now).unwrap();
    let m = read(&bye.packet).unwrap();
    assert!(m.answer && m.answers.iter().all(|r| r.ttl == 0 && r.name == Name::of("aurora.local")) && m.answers.len() == 1 && m.more.is_empty());
    l.run(3000);
    assert_eq!(l.names(), ["den.local"]);
    // None, or without an address, or one that cannot be a name.
    for (name, addrs) in [("", &[ip(16)][..]), ("den", &[]), ("a.b", &[ip(16)]), ("den\u{e9}", &[ip(16)])] {
        let now = l.now;
        l.hosts[0].set("den", &[ip(16)], now);
        l.run(3000);
        assert_eq!(l.names(), ["den.local"]);
        let now = l.now;
        l.hosts[0].set(name, addrs, now);
        assert!(l.hosts[0].next(now).is_some_and(|o| read(&o.packet).unwrap().answers[0].ttl == 0));
        assert!((l.hosts[0].state(), l.hosts[0].wake(), l.hosts[0].next(now + 100)) == (State::Off, None, None), "{name}");
    }
}

#[test]
fn answers_that_are_none() {
    let good = { let mut h = host_like("printer"); h.addrs = vec![ip(7)]; h.records(9, 120, &[(A, IN)], false) };
    assert_eq!(addresses(&good, 9, "Printer.LOCAL", false), Some((vec![ip(7)], 120)));
    assert_eq!(addresses(&good, 9, "printer.local", true), Some((vec![], 120)), "it says that it has none");
    assert_eq!(addresses(&good, 8, "printer.local", false), None);
    assert_eq!(addresses(&good, 9, "other.local", false), None);
    assert_eq!(addresses(&question(9, "printer.local"), 9, "printer.local", false), None);
    // Only an IPv6 address: that there is no IPv4 one it does not say.
    let six = { let mut h = host_like("x"); h.addrs = vec![[0xfd; 16]]; h.records(0, 120, &[], true) };
    let silent = [&six[..11], &[0], &six[12..12 + 9 + 26]].concat();
    assert_eq!((addresses(&six, 0, "x.local", false), addresses(&six, 0, "x.local", true)), (Some((vec![], 120)), Some((vec![[0xfd; 16]], 120))));
    assert_eq!((addresses(&silent, 0, "x.local", false), addresses(&silent, 0, "x.local", true)), (None, Some((vec![[0xfd; 16]], 120))));
    for bad in [[127, 0, 0, 1], [0, 0, 0, 0], [224, 0, 0, 251], [255, 255, 255, 255]] {
        assert_eq!(addresses(&claim("x", v4(bad)), 0, "x.local", false), Some((vec![], 120)), "{bad:?}");
    }
    // Cut off anywhere, or with any one byte changed: no panic, and never an endless one.
    let mut h = Host::new(3);
    h.set("printer", &[ip(7), [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]], 0);
    while h.state() != State::Settled { h.next(1_000_000); h.at = 0; }
    let probe = { let mut p = Host::new(3); p.set("printer", &[ip(8)], 0); p.next(1000).unwrap().packet };
    for whole in [good, probe, question(5, "printer.local")] {
        for n in 0..whole.len() {
            let _ = addresses(&whole[..n], 9, "printer.local", false);
            h.take(&whole[..n], ip(9), PORT, 0);
            for v in [0, 1, 0x3F, 0x80, 0xC0, 0xFF] {
                let mut b = whole.clone();
                b[n] = v;
                let _ = addresses(&b, 9, "printer.local", false);
                for port in [PORT, 1234] { h.take(&b, ip(9), port, 0); }
                let mut sent = 0;
                while h.next(0).is_some() { sent += 1; assert!(sent < 20); }
            }
        }
    }
    // A name that points at itself.
    let mut b = head(0, 0x8400, [0, 1, 0, 0]);
    b.extend_from_slice(&[0xC0, 12, 0, 1, 0, 1, 0, 0, 0, 1, 0, 4, 1, 2, 3, 4]);
    assert!(read(&b).is_none());
}

#[test]
fn frames_there_and_back() {
    let (me, you) = ([2, 0, 0, 0, 0, 1], [2, 0, 0, 0, 0, 2]);
    let six: Addr = [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xfe, 0, 0, 1];
    for (src, group, etype) in [(ip(15), [0x01, 0x00, 0x5e, 0, 0, 0xfb], [8, 0]), (six, [0x33, 0x33, 0, 0, 0, 0xfb], [0x86, 0xdd])] {
        for packet in [&b"an odd one."[..], &b"even"[..], &[]] {
            let f = frame(me, src, None, packet);
            assert_eq!((&f[..6], &f[6..12], &f[12..14]), (&group[..], &me[..], &etype[..]));
            assert_eq!(heard(&f, you), Some((me, src, PORT, packet)));
            assert_eq!(heard(&f, me), None, "sent back by an access point");
            // Padded to the least length a frame has; and cut off.
            let mut long = f.clone();
            long.resize(f.len() + 9, 7);
            assert_eq!(heard(&long, you), Some((me, src, PORT, packet)));
            for n in 0..f.len() { assert_eq!(heard(&f[..n], you), None, "{n}"); }
            // Any bit that is wrong shows, but for those no checksum covers: the MAC addresses, and in IPv6 the traffic
            // class, flow label and hop limit.
            for bit in 96..f.len() * 8 {
                let mut b = f.clone();
                b[bit / 8] ^= 0x80 >> (bit % 8);
                if heard(&b, you).is_some() { assert!(src == six && (matches!(bit / 8, 14..18) && bit >= 14 * 8 + 4 || bit / 8 == 21), "{bit}"); }
            }
        }
        let f = frame(me, src, Some((you, src, 40000)), b"x");
        assert_eq!((&f[..6], heard(&f, you)), (&you[..], None), "to another port");
    }
    // Its checksums as another program works them out: from 10.0.2.15 to the group, "hi".
    let f = frame(me, ip(15), None, b"hi");
    assert_eq!(f[14..], [0x45, 0, 0, 30, 0, 0, 0x40, 0, 0xff, 0x11, 0x8e, 0xc4, 10, 0, 2, 15, 224, 0, 0, 251, 0x14, 0xe9, 0x14, 0xe9, 0, 10, 0x80, 0x94, b'h', b'i'][..]);
}
