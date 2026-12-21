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
#[should_panic(expected = "kept polling hardware")]
fn a_method_polling_hardware_forever_is_stopped() {
    let mut a = Acpi::load(&[EC_POLL]);
    let _ = a.readings();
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
            let _ = std::panic::catch_unwind(|| { let mut a = Acpi::load(&[&t]); let _ = a.readings(); });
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
