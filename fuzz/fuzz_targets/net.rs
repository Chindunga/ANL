//! Frames from the network, before anything has vouched for them: the packet filter in the kernel's path (every
//! frame both ways), router advertisements, DHCPv6 answers, the names and key in a certificate, and the saved firewall rules.
//! Input: frames, each after its length (two bytes, little-endian; the top bit says it is ours, going out).
#![no_main]
use libfuzzer_sys::fuzz_target;
use netproto::{dhcp6, filter, ndp, x509};

fuzz_target!(|data: &[u8]| {
    let mut fw = filter::Firewall::default();
    let _ = fw.listen(filter::Proto::Tcp, 80, true);
    let (mut b, mut now) = (data, 0u64);
    let mut six = dhcp6::Client::new([2, 0, 0, 0, 0, 1]);
    while b.len() >= 2 {
        let n = u16::from_le_bytes([b[0], b[1]]);
        let end = 2 + ((n & 0x7FF) as usize).min(b.len() - 2);
        let f = &b[2..end];
        // The same frame both ways round must be judged by the same parse.
        let _ = filter::classify(f);
        let _ = if n & 0x8000 != 0 { fw.release(f, now) } else { fw.admit(f, now) };
        let _ = ndp::claimed(f, [2, 0, 0, 0, 0, 1]);
        if let Some(a) = ndp::parse_advert(f) {
            let mut n = ndp::Nets::default();
            for t in [0, 5, 7_200_000, 90_000_000] { n.note(&a, [2, 0, 0, 0, 0, 1], t); let _ = n.step(t, true, || Some([t as u8; 16])); assert!(n.addrs().count() <= 6); }
        }
        // The client's number for its questions is always the same here, so answers can be right.
        for e in six.input(f, now) { if let dhcp6::Event::Bound(l) | dhcp6::Event::Renewed(l) = e { assert!(l.addr[0] != 0xff && l.renew <= l.rebind && l.preferred <= l.valid && l.renew >= now + 10_000); } }
        assert!(six.dns().len() <= dhcp6::DNS_MAX);
        now += (n >> 11 & 0xF) as u64 * 1000;
        let mut sent = 0;
        while six.step(dhcp6::Want::Address, now, || Some([1, 2, 3, 0])).0.is_some() { sent += 1; assert!(sent < 4); }
        b = &b[end..];
    }
    // Given back once: a message that names the server, and nothing is left to give.
    let had = six.lease().is_some();
    assert_eq!(six.release(now, [4, 5, 6, 0]).is_some_and(|m| m[..4] == [8, 4, 5, 6] && m.len() > 50), had);
    assert!(six.lease().is_none() && six.release(now, [0; 4]).is_none());
    for (k, f) in fw.flows() { let _ = filter::Firewall::flow_words(k, f, now); }
    let _ = (x509::names(data), x509::p256_key(data), x509::certificates(data));
    if let Some(k) = x509::rsa_key(data) { let _ = k.verify_pss::<sha2::Sha256>(&[7; 32], &data[data.len().saturating_sub(256)..]); }
    if let Ok(t) = core::str::from_utf8(data) {
        let _ = ndp::parse_ip6(t);
        // Rules that were read are written the way they are read.
        fw.load_text(t);
        let saved = fw.save_text();
        let mut again = filter::Firewall::default();
        again.load_text(&saved);
        assert_eq!(again.save_text(), saved);
    }
});
