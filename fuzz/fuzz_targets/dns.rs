//! DNS answers from the network (a hostile resolver or a forged packet must not crash netd): every parse of a
//! fuzzer packet as the answer to a fixed query, with its id taken from the packet so the deeper parts are
//! reached. The same for `printd`'s search for printers, whose answers come from any machine on the network.
#![no_main]
use libfuzzer_sys::fuzz_target;
use netproto::dns;

fuzz_target!(|data: &[u8]| {
    let id = if data.len() >= 2 { u16::from_be_bytes([data[0], data[1]]) } else { 0 };
    let _ = dns::parse(data, id, "example.com");
    let _ = dns::parse(data, id, "www.example.com");
    let mut f = printproto::mdns::Finder::printers(id);
    if f.take(data) { let _ = (f.found(), f.addresses(), f.query()); }
});
