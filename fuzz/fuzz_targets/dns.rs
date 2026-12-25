//! DNS answers from the network (a hostile resolver or a forged packet must not crash netd): every parse of a
//! fuzzer packet as the answer to a fixed query, with its id taken from the packet so the deeper parts are
//! reached. The same for `printd`'s search for printers, whose answers come from any machine on the network, and for the
//! keeper of this computer's name on it, which must have few packets to send for each one it is sent.
#![no_main]
use libfuzzer_sys::fuzz_target;
use netproto::{dns, filter::v4, mdns};

fuzz_target!(|data: &[u8]| {
    let id = if data.len() >= 2 { u16::from_be_bytes([data[0], data[1]]) } else { 0 };
    let _ = dns::parse(data, id, "example.com");
    let _ = dns::parse(data, id, "www.example.com");
    let mut f = printproto::mdns::Finder::printers(id);
    if f.take(data) { let _ = (f.found(), f.addresses(), f.query()); }
    let _ = mdns::addresses(data, id, "example.local", id & 1 == 0);
    let _ = mdns::heard(data, [0; 6]);
    // The name is asked for, said, or this machine's for long; the packet comes from a responder or from who just asks.
    for (steps, port) in [(1, mdns::PORT), (5, mdns::PORT), (9, 40000)] {
        let mut h = mdns::Host::new(7);
        h.set("example", &[v4([10, 0, 0, 1])], 0);
        for t in 0..steps { h.next(t * 1000 + 300); }
        h.take(data, v4([10, 0, 0, 2]), port, 9000);
        let sent = (0..9).take_while(|_| h.next(9000).is_some()).count();
        assert!(sent <= 2, "{sent} packets for one");
        let _ = h.event();
    }
});
