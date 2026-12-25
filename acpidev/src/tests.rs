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
    let mut a = <Acpi>::load(&[POWER]);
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
    let mut a = <Acpi>::load(&[POWER, EC]);
    assert_eq!(a.loaded, 2, "{:?}", a.problems);
    let r = a.readings();
    let bat1 = r.batteries.iter().find(|d| d.name == "BAT1").expect("BAT1");
    assert_eq!(bat1.value, Value::NeedsHardware);
    assert!(lines(&r).contains(&String::from("battery BAT1 needs hardware acpid may not use (not read)")));
    // The other battery still reads.
    assert!(matches!(r.batteries.iter().find(|d| d.name == "BAT0").unwrap().value, Value::Read(_)));
}

#[test]
fn a_method_polling_hardware_costs_only_its_own_device() {
    let mut a = <Acpi>::load(&[POWER, EC_POLL]);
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
    let a = <Acpi>::load(&[&bad, &short, &other, &[1, 2, 3]]);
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
            let _ = <Acpi>::load(&[&t]).readings();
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
    let mut a = <Acpi>::load(&[include_bytes!("../testdata/power-hot-ssdt.aml")]);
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

/// An embedded controller that is strict about its protocol: a command only when it can take one, and only the two
/// that read. `slow`: how many looks at its status each step takes. `dead`: it never answers.
struct Controlled { ram: [u8; 256], events: Vec<u8>, slow: u32, dead: bool, busy: u32, want: Option<u8>, out: Option<u8>, reads: u32 }
impl Controlled {
    fn new() -> Controlled {
        let mut ram = [0; 256];
        ram[0x10..0x19].copy_from_slice(&[1, 0x10, 0x27, 0xA8, 0x61, 0x28, 0x2D, 0x50, 0xC3]);
        ram[0x20] = 1;
        Controlled { ram, events: Vec::new(), slow: 3, dead: false, busy: 0, want: None, out: None, reads: 0 }
    }
}
impl ec::Ports for std::rc::Rc<core::cell::RefCell<Controlled>> {
    fn status(&mut self) -> u8 {
        let mut c = self.borrow_mut();
        if c.dead { return 0x02; }
        if c.busy > 0 { c.busy -= 1; return 0x02; }
        c.out.is_some() as u8 | (!c.events.is_empty() as u8) << 5
    }
    fn command(&mut self, op: u8) {
        let mut c = self.borrow_mut();
        assert!(c.busy == 0 && c.out.is_none() && c.want.is_none());
        match op { ec::READ => c.want = Some(op), ec::QUERY => { c.out = Some(if c.events.is_empty() { 0 } else { c.events.remove(0) }); } op => panic!("command {:#x}", op) }
        c.busy = c.slow;
    }
    fn data(&mut self) -> u8 { let mut c = self.borrow_mut(); c.busy = 0; c.out.take().expect("no byte waits") }
    fn send(&mut self, b: u8) {
        let mut c = self.borrow_mut();
        assert!(c.busy == 0 && c.want.take().is_some());
        c.out = Some(c.ram[b as usize]);
        c.busy = c.slow;
        c.reads += 1;
    }
    fn pause(&mut self, _: u32) {}
}
const LAPTOP: &[u8] = include_bytes!("../testdata/ec.aml");

#[test]
fn a_laptop_battery_is_read_through_the_embedded_controller() {
    let mut a = Acpi::load(&[LAPTOP]);
    assert_eq!(a.problems, Vec::<String>::new());
    assert_eq!(a.controller(), Some(Controller { data: 0x62, command: 0x66, gpe: Some(7) }));
    let ec = std::rc::Rc::new(core::cell::RefCell::new(Controlled::new()));
    // Before the ports are there, nothing behind them reads.
    assert_eq!(a.readings().lids[0].value, Value::NeedsHardware);
    a.connect(ec.clone());
    let l = lines(&a.readings());
    assert_eq!(l[0], "battery BAT1 50% discharging, 10.0 W, 25000/50000 mWh (design 50000), 11.5 V, about 2 h 30 min left");
    assert_eq!(l[1], "lid LID1 open");
    ec.borrow_mut().ram[0x20] = 0;
    assert_eq!(a.readings().lids[0].value, Value::Read(false));
}

#[test]
fn events_run_the_firmware_s_methods() {
    let mut a = Acpi::load(&[LAPTOP]);
    let ec = std::rc::Rc::new(core::cell::RefCell::new(Controlled::new()));
    a.connect(ec.clone());
    // 7 is the controller's, 0x15 has a method; 0x1B is there to wake the machine.
    assert_eq!(a.events(), [7, 0x15]);
    ec.borrow_mut().events = vec![0x17, 0x99, 0x20];
    assert!(a.event(7));
    assert_eq!(a.told(), ["LID1 0x80", "BAT1 0x80"]);
    assert!(a.event(0x15) && !a.event(0x16));
    assert_eq!(a.told(), ["BAT1 0x80"]);
    // Buttons are in the readings after they were pressed, once.
    ec.borrow_mut().events = vec![0x40, 0x41, 0x40];
    assert!(a.event(7));
    assert_eq!(a.told(), ["SLB1 0x80", "PWB1 0x80", "SLB1 0x80"]);
    let r = a.readings();
    assert_eq!(r.pressed, [wire::BUTTON_SLEEP, wire::BUTTON_POWER]);
    let sent: Vec<_> = telemetry(&r).iter().filter_map(|t| wire::Telemetry::decode(t.0, &t.3)).filter(|t| matches!(t, wire::Telemetry::Button { .. })).collect();
    assert_eq!(sent, [wire::Telemetry::Button { which: wire::BUTTON_SLEEP }, wire::Telemetry::Button { which: wire::BUTTON_POWER }]);
    assert!(a.readings().pressed.is_empty());
    // One that writes to the controller ends there.
    ec.borrow_mut().events = vec![0x30];
    let before = ec.borrow().ram;
    assert!(a.event(7));
    assert!(a.told().is_empty() && ec.borrow().ram == before);
}

#[test]
fn a_controller_that_does_not_answer_is_left_alone() {
    let mut a = Acpi::load(&[LAPTOP, POWER]);
    let ec = std::rc::Rc::new(core::cell::RefCell::new(Controlled::new()));
    ec.borrow_mut().dead = true;
    a.connect(ec.clone());
    let r = a.readings();
    assert_eq!(r.batteries.iter().find(|d| d.name == "BAT1").unwrap().value, Value::NeedsHardware);
    assert!(matches!(r.batteries.iter().find(|d| d.name == "BAT0").unwrap().value, Value::Read(_)));
    assert_eq!(ec.borrow().reads, 0);
    // It is tried again with the next readings.
    ec.borrow_mut().dead = false;
    assert_eq!(a.readings().lids.iter().find(|d| d.name == "LID1").unwrap().value, Value::Read(true));
}

#[path = "../../abi/acpiipc.rs"]
#[allow(dead_code)]
mod ipc;

#[test]
fn the_kernel_lets_acpid_only_read_the_controller() {
    use ipc::{ec_write, EC_COMMAND, EC_DATA};
    assert_eq!((ec::READ, ec::QUERY), (ipc::EC_READ, ipc::EC_QUERY));
    for v in 0..=255 {
        let want = match v { 0x80 => Some(true), 0x84 => Some(false), _ => None };
        assert!([false, true].iter().all(|&r| ec_write(r, EC_COMMAND, v) == want));
        // The data port takes the one byte after "read": which register.
        assert_eq!((ec_write(true, EC_DATA, v), ec_write(false, EC_DATA, v)), (Some(false), None));
        assert_eq!(ec_write(true, 0x64, v), None);
    }
}

#[test]
fn ports_come_from_a_resource_list() {
    assert_eq!(ports(&[0x47, 1, 0x62, 0, 0x62, 0, 0, 1, 0x4B, 0x66, 0, 1, 0x79, 0, 0x47]), [0x62, 0x66]);
    assert_eq!(ports(&[0x8A, 2, 0, 9, 9, 0x4B, 0x10, 0, 1]), [0x10]);
    assert!(ports(&[0x8A, 0xFF, 0xFF]).is_empty() && ports(&[0x47, 1]).is_empty() && ports(&[]).is_empty());
}
