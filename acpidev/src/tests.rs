extern crate std;
use super::*;
use alloc::vec;

const POWER: &[u8] = include_bytes!("../testdata/power-ssdt.aml");
const EC: &[u8] = include_bytes!("../testdata/ec-ssdt.aml");
const EC_POLL: &[u8] = include_bytes!("../testdata/ec-poll-ssdt.aml");

#[test]
fn eisa_ids_match_the_aml_encoding() {
    // EisaId("PNP0C0A") is stored as the bytes 41 D0 0C 0A.
    assert_eq!(eisa("PNP0C0A"), u32::from_le_bytes([0x41, 0xD0, 0x0C, 0x0A]) as u64);
    assert_eq!(eisa("PNP0C0D"), u32::from_le_bytes([0x41, 0xD0, 0x0C, 0x0D]) as u64);
    assert_eq!(eisa("bad"), 0);
}

#[test]
fn finds_and_reads_the_power_devices() {
    let mut a = Acpi::load(&[POWER]);
    assert_eq!(a.loaded, 1, "{:?}", a.problems);
    let kinds: Vec<Kind> = a.devices().iter().map(|d| d.1).collect();
    for k in [Kind::Battery, Kind::Adapter, Kind::Lid, Kind::Fan, Kind::PowerButton, Kind::Zone] { assert!(kinds.contains(&k), "{:?} in {:?}", k, kinds); }
    let r = a.readings();
    let Value::Read(b) = &r.batteries[0].value else { panic!("{:?}", r.batteries) };
    assert_eq!(r.batteries[0].name, "BAT0");
    assert!(b.present && b.watts);
    assert_eq!((b.design, b.full, b.remaining, b.rate, b.voltage), (Some(48000), Some(45000), Some(33750), Some(9000), Some(11400)));
    assert_eq!(b.percent(), Some(75));
    assert_eq!(r.adapters[0].value, Value::Read(false));
    assert_eq!(r.lids[0].value, Value::Read(true));
    assert_eq!(r.fans[0].value, Value::Read(true));
    assert_eq!(r.zones[0].value, Value::Read(Zone { temp: 3132, passive: Some(3582), critical: Some(3732) }));
    assert_eq!(r.power_buttons, 1);
    let l = lines(&r);
    assert_eq!(l[0], "battery BAT0 75% discharging, 9.0 W, 33750/45000 mWh (design 48000), 11.4 V, about 3 h 45 min left");
    assert!(l.contains(&String::from("ac ADP0 offline")), "{:?}", l);
    assert!(l.contains(&String::from("lid LID0 open")), "{:?}", l);
    assert!(l.contains(&String::from("thermal TZ00 40.0 C (passive 85.0 C, critical 100.0 C)")), "{:?}", l);
    assert_eq!(l.last().unwrap(), "summary 1 battery, 1 AC adapter, 1 lid, 1 fan, 1 thermal zone, 1 button");
    // The strings in _BIF (model, serial, type, OEM) are never printed.
    assert!(!l.iter().any(|x| x.contains("AURA-BAT") || x.contains("0001")), "{:?}", l);
    // Reading again gives the same values (methods are re-run, nothing is cached wrongly).
    assert_eq!(a.readings(), r);
}

#[test]
fn a_battery_behind_the_embedded_controller_is_not_trusted() {
    let mut a = Acpi::load(&[POWER, EC]);
    assert_eq!(a.loaded, 2, "{:?}", a.problems);
    let r = a.readings();
    let bat1 = r.batteries.iter().find(|d| d.name == "BAT1").expect("BAT1");
    assert_eq!(bat1.value, Value::NeedsHardware);
    assert!(lines(&r).contains(&String::from("battery BAT1 needs the embedded controller (not read)")));
    // The other battery still reads.
    assert!(matches!(r.batteries.iter().find(|d| d.name == "BAT0").unwrap().value, Value::Read(_)));
}

#[test]
fn a_method_polling_hardware_costs_only_its_own_device() {
    let mut a = Acpi::load(&[POWER, EC_POLL]);
    let r = a.readings();
    assert_eq!(r.batteries.iter().find(|d| d.name == "BAT1").unwrap().value, Value::NeedsHardware);
    assert!(matches!(r.batteries.iter().find(|d| d.name == "BAT0").unwrap().value, Value::Read(_)));
}

#[test]
fn bad_tables_are_refused_with_a_reason() {
    let mut bad = POWER.to_vec();
    bad[40] ^= 0xFF;
    let mut short = POWER.to_vec();
    short.truncate(100);
    let mut other = POWER.to_vec();
    other[..4].copy_from_slice(b"FACP");
    let a = Acpi::load(&[&bad, &short, &other, &[1, 2, 3]]);
    assert_eq!(a.loaded, 0);
    assert_eq!(a.problems.len(), 4, "{:?}", a.problems);
    assert!(a.problems[0].contains("checksum"));
    assert!(a.problems[1].contains("length"));
    assert!(a.problems[2].contains("not an AML table"));
    assert!(a.devices().is_empty());
    assert_eq!(lines(&Readings::default()), vec![String::from("summary 0 batteries, 0 AC adapters, 0 lids, 0 fans, 0 thermal zones, 0 buttons")]);
}

#[test]
fn garbage_after_a_valid_header_does_not_panic() {
    // A table with a valid header and checksum but random AML: the interpreter must refuse it, not crash.
    let mut seed = 0x1234_5678u32;
    for len in [1usize, 7, 64, 300] {
        for _ in 0..50 {
            let mut t = POWER[..36].to_vec();
            for _ in 0..len { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; t.push(seed as u8); }
            let n = t.len() as u32;
            t[4..8].copy_from_slice(&n.to_le_bytes());
            t[9] = 0;
            t[9] = 0u8.wrapping_sub(t.iter().fold(0u8, |a, &b| a.wrapping_add(b)));
            let _ = Acpi::load(&[&t]).readings();
        }
    }
}

#[test]
fn milliamp_batteries_convert_with_the_voltage() {
    let b = Battery { present: true, watts: false, full: Some(4000), remaining: Some(1000), rate: Some(500), voltage: Some(12000), state: 1, ..Default::default() };
    let r = Readings { batteries: vec![Device { name: String::from("BAT0"), value: Value::Read(b) }], ..Default::default() };
    assert_eq!(lines(&r)[0], "battery BAT0 25% discharging, 6.0 W, 1000/4000 mAh, 12.0 V, about 2 h 0 min left");
}

#[test]
fn celsius_formats_below_zero() {
    assert_eq!(celsius(2732), "0.0");
    assert_eq!(celsius(2632), "-10.0");
    assert_eq!(celsius(3105), "37.3");
}

#[test]
fn time_left_follows_the_rate() {
    let mut b = Battery { present: true, watts: true, full: Some(45000), remaining: Some(33750), rate: Some(9000), state: 1, ..Default::default() };
    assert_eq!(b.minutes_left(), Some((225, false)));
    b.state = 2;
    assert_eq!(b.minutes_left(), Some((75, true)), "charging: to full");
    b.state = 0;
    assert_eq!(b.minutes_left(), None, "idle");
    b.state = 1; b.rate = Some(0);
    assert_eq!(b.minutes_left(), None, "no rate");
    b.rate = Some(0xFFFF_FFFF);
    assert_eq!(b.minutes_left(), None, "unknown rate");
    b.rate = Some(1);
    assert_eq!(b.minutes_left(), Some((6000, false)), "capped");
}

#[test]
fn the_hot_test_table_becomes_telemetry() {
    // scripts/mk-power-ssdt.py --hot: what the acpi QEMU suite runs with. acpid only reports; powerd decides.
    let mut a = Acpi::load(&[include_bytes!("../testdata/power-hot-ssdt.aml")]);
    let r = a.readings();
    assert_eq!(r.zones.len(), 2);
    let recs = telemetry(&r);
    let decoded: Vec<wire::Telemetry> = recs.iter().map(|(k, _, f, b)| { assert_eq!(*f, 0); wire::Telemetry::decode(*k, b).expect("valid record") }).collect();
    assert!(decoded.contains(&wire::Telemetry::Thermal { temp_mc: 92_500, passive_mc: Some(85_000), critical_mc: Some(100_000) }));
    assert!(decoded.contains(&wire::Telemetry::Thermal { temp_mc: 40_000, passive_mc: Some(85_000), critical_mc: Some(100_000) }));
    assert!(decoded.contains(&wire::Telemetry::Ac { online: false }));
    assert!(decoded.iter().any(|t| matches!(t, wire::Telemetry::Battery { percent: 75, state: wire::BAT_DISCHARGING, critical: false, health: Some(93), minutes: Some(225) })));
    assert_eq!(decoded.last(), Some(&wire::Telemetry::End { count: (recs.len() - 1) as u8 }));
    assert!(tele_line(&recs[0]).starts_with("tele "));
}

#[test]
fn unreadable_devices_are_flagged_not_invented() {
    let r = Readings { batteries: alloc::vec![Device { name: "BAT0".into(), value: Value::NeedsHardware }],
        zones: alloc::vec![Device { name: "TZ0".into(), value: Value::Failed }], ..Default::default() };
    let recs = telemetry(&r);
    assert_eq!(recs.len(), 3);
    assert!(recs[..2].iter().all(|r| r.2 == wire::TF_UNREADABLE));
}

/// The interpreter on a memory that starts as zeros.
#[derive(Default)]
struct Plain(alloc::collections::BTreeMap<(u8, u64), u8>);
impl aml::Hardware for Plain {
    fn read(&mut self, s: u8, at: u64, bits: u32) -> Option<u64> { Some((0..bits as u64 / 8).rev().fold(0, |a, i| a << 8 | *self.0.get(&(s, at + i)).unwrap_or(&0) as u64)) }
    fn write(&mut self, s: u8, at: u64, bits: u32, v: u64) -> Option<()> { for i in 0..bits as u64 / 8 { self.0.insert((s, at + i), (v >> (i * 8)) as u8); } Some(()) }
}
fn show(v: &aml::Value) -> String {
    match v {
        aml::Value::Int(n) => format!("{:X}", n),
        aml::Value::Str(_) => format!("{:?}", v.as_str().unwrap()),
        aml::Value::Buf(b) => format!("<{}>", b.borrow().iter().map(|b| format!("{:02X}", b)).collect::<Vec<_>>().join(" ")),
        aml::Value::Pkg(_) => format!("({})", v.items().unwrap().iter().map(show).collect::<Vec<_>>().join(", ")),
        aml::Value::None => "none".into(),
        _ => "ref".into(),
    }
}

/// Every operator, against the answers of ACPICA, the reference implementation (scripts/aml-compare.py makes them).
#[test]
fn operators_answer_as_acpica_does() {
    let table: &[u8] = include_bytes!("../testdata/ops.aml");
    let mut a = Aml::new(Plain::default());
    a.refill(1_000_000);
    a.load(table[8], true, &table[36..]).unwrap();
    assert!(a.notes.is_empty(), "{:?}", a.notes);
    let mut n = 0;
    for line in include_str!("../testdata/ops.txt").lines() {
        let (name, want) = line.split_once(' ').unwrap();
        let id = a.find(aml::ROOT, &aml::Name::new(name)).unwrap();
        a.refill(100_000);
        let got = a.eval(id, &[]).map_or("error".into(), |v| show(&v));
        assert_eq!(got, want, "{}", name);
        n += 1;
    }
    assert!(n >= 120);
}

/// A table of these bytes, run to the end of its limits.
fn run(code: &[u8], budget: u64) -> (Result<(), aml::Error>, Aml<Plain>) {
    let mut a = Aml::new(Plain::default());
    a.refill(budget);
    let r = a.load(2, true, code);
    (r, a)
}

#[test]
fn code_that_never_ends_or_nests_without_end_is_stopped() {
    // Method (AAAA) { While (One) {} }, and Method (AAAA) { AAAA () }.
    let (_, mut a) = run(b"\x14\x09AAAA\x00\xA2\x02\x01", 1000);
    let id = a.find(aml::ROOT, &aml::Name::new("AAAA")).unwrap();
    assert_eq!(a.eval(id, &[]).unwrap_err(), aml::Error::Budget);
    let (_, mut a) = run(b"\x14\x0AAAAA\x00AAAA", 100_000);
    let id = a.find(aml::ROOT, &aml::Name::new("AAAA")).unwrap();
    a.refill(100_000);
    assert_eq!(a.eval(id, &[]).unwrap_err(), aml::Error::Depth);
    // A buffer of 4 GiB, and terms in terms in terms.
    assert_eq!(run(b"\x08BUF0\x11\x06\x0C\xFF\xFF\xFF\xFF", 1000).0, Err(aml::Error::Size));
    let mut deep = vec![0x92u8; 5000];
    deep.push(0);
    assert_eq!(run(&deep, 100_000).0, Err(aml::Error::Depth));
}

#[test]
fn a_mistake_in_one_device_does_not_cost_the_others() {
    // Device (BAD0) { 0xF0 }, Device (GOOD) { Name (VAL, 5) }.
    let (r, a) = run(b"\x5B\x82\x06BAD0\xF0\x5B\x82\x0CGOOD\x08VAL_\x0A\x05", 1000);
    assert_eq!(r, Ok(()));
    assert_eq!(a.notes.len(), 1, "{:?}", a.notes);
    assert!(a.find(aml::ROOT, &aml::Name::new("\\GOOD.VAL")).is_some());
}

#[test]
fn a_package_cannot_hold_itself() {
    // Name (PKG, Package (1) {}), Method (LOOP) { Index (PKG, 0) = Index (PKG, 0); PKG [0] = PKG (over and over) }.
    let (_, mut a) = run(b"\x08PKG_\x12\x02\x01\x14\x21LOOP\x00\x70\x88PKG_\x00\x00\x88PKG_\x00\x00\x70PKG_\x88PKG_\x00\x00", 10_000);
    let id = a.find(aml::ROOT, &aml::Name::new("LOOP")).unwrap();
    let mut last = Ok(());
    for _ in 0..100 { a.refill(100_000); last = a.eval(id, &[]).map(|_| ()); }
    assert_eq!(last, Err(aml::Error::Depth));
}

/// acpid runs the interpreter on a stack of 1 MiB. The deepest nesting must fit in half of it, whatever nests: here
/// with the larger frames of a test build.
#[test]
fn the_deepest_nesting_fits_the_stack() {
    // While (One) { ... } in itself, If in itself, and a method that calls itself from a buffer's size.
    let nest = |op: u8| {
        let mut c = vec![0xA5u8];
        for _ in 0..200 { let n = c.len() + 1 + 2; let mut o = vec![op, 0x40 | (n & 0xF) as u8, (n >> 4) as u8, 1]; o.append(&mut c); c = o; }
        c
    };
    let call = b"\x14\x10LOOP\x00\xA4\x72\x11\x05LOOP\x00\x00".to_vec();
    for code in [nest(0xA0), nest(0xA2), vec![0x80; 5000], [vec![0x88; 5000], vec![0]].concat(), call] {
        std::thread::Builder::new().stack_size(512 << 10).spawn(move || {
            let (r, mut a) = run(&code, 1_000_000);
            let e = match a.find(aml::ROOT, &aml::Name::new("LOOP")) { Some(id) => { a.refill(1_000_000); a.eval(id, &[]).unwrap_err() } None => r.err().or(a.notes.first().map(|n| { assert!(n.contains("Depth"), "{}", n); aml::Error::Depth })).unwrap() };
            assert_eq!(e, aml::Error::Depth);
        }).unwrap().join().unwrap();
    }
}
