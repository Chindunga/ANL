//! The firmware's AML, as `acpid` runs it: loading the tables, finding the power devices, evaluating their methods and
//! writing what they say as lines and telemetry. Then with an embedded controller and its events, and everything in the
//! tables again on hardware that answers. The input is the first table's length (two bytes) and two table bodies.
#![no_main]
use acpidev::aml::{Aml, Error, Hardware, ROOT};
use acpidev::ec::Ports;
use acpidev::wire::{Telemetry, TELE_END, TELE_SET_MAX};
use libfuzzer_sys::fuzz_target;

/// Hardware that answers something else each time.
struct Answers(u64);
impl Hardware for Answers {
    fn read(&mut self, space: u8, address: u64, bits: u32) -> Option<u64> { self.0 = self.0.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(address ^ space as u64); Some(self.0 >> (64 - bits)) }
    fn write(&mut self, _: u8, _: u64, _: u32, value: u64) -> Option<()> { self.0 ^= value; Some(()) }
}

impl Ports for Answers {
    fn status(&mut self) -> u8 { self.read(1, 0x66, 8).unwrap() as u8 & 0x21 }
    fn command(&mut self, c: u8) { assert!(c == 0x80 || c == 0x84); }
    fn data(&mut self) -> u8 { self.read(1, 0x62, 8).unwrap() as u8 }
    fn send(&mut self, _: u8) {}
    fn pause(&mut self, _: u32) {}
}

/// A table with a header that passes the checks, so the fuzzer works on the bytecode.
fn table(sig: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut t = vec![0u8; 36];
    t[..4].copy_from_slice(sig);
    t[4..8].copy_from_slice(&(36 + body.len() as u32).to_le_bytes());
    t[8] = 2;
    t.extend_from_slice(body);
    t[9] = 0u8.wrapping_sub(t.iter().fold(0u8, |a, &b| a.wrapping_add(b)));
    t
}

fuzz_target!(|data: &[u8]| {
    let Some((n, rest)) = data.split_first_chunk::<2>() else { return };
    let (a, b) = rest.split_at((u16::from_le_bytes(*n) as usize).min(rest.len()));
    let tables = [table(b"DSDT", a), table(b"SSDT", b)];
    let mut acpi = <acpidev::Acpi>::load(&[&tables[0], &tables[1]]);
    for _ in 0..2 {
        let r = acpi.readings();
        for l in acpidev::lines(&r) { assert!(!l.is_empty()); }
        let t = acpidev::telemetry(&r);
        assert!(!t.is_empty() && t.len() <= TELE_SET_MAX);
        for (i, rec) in t.iter().enumerate() {
            assert_eq!(rec.0 == TELE_END, i + 1 == t.len());
            // What acpid sends, the kernel takes.
            assert!(Telemetry::decode(rec.0, &rec.3).is_some(), "{}", acpidev::tele_line(rec));
        }
    }
    // With an embedded controller, and its events.
    let mut acpi = acpidev::Acpi::<Answers>::load(&[&tables[0], &tables[1]]);
    acpi.connect(Answers(2));
    for n in acpi.events().into_iter().take(4) { acpi.event(n); }
    assert!(acpi.told().len() <= 32);
    let _ = acpi.readings();
    let mut aml = Aml::new(Answers(1));
    for (i, t) in tables.iter().enumerate() { aml.refill(200_000); let _ = aml.load(2 - (a.len() % 2) as u8, i == 0, &t[36..]); }
    aml.refill(200_000);
    let mut todo = vec![ROOT];
    while let Some(id) = todo.pop() {
        todo.extend(aml.children(id));
        if aml.eval(id, &[]).err() == Some(Error::Budget) { break; }
    }
});
