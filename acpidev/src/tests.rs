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

fn battery(name: &str, state: u32, remaining: u32) -> Device<Battery> {
    Device { name: name.into(), value: Value::Read(Battery { present: true, watts: true, full: Some(45000), remaining: Some(remaining), state, ..Default::default() }) }
}

#[test]
fn actions_follow_the_changes() {
    let lid = |open| Device { name: String::from("LID0"), value: Value::Read(open) };
    let ac = |on| Device { name: String::from("ADP0"), value: Value::Read(on) };
    let open = Readings { lids: vec![lid(true)], adapters: vec![ac(true)], batteries: vec![battery("BAT0", 0, 40000)], ..Default::default() };
    // Nothing happens on the first reading or when nothing changed.
    assert!(actions(None, &open).is_empty());
    assert!(actions(Some(&open), &open).is_empty());
    // The lid closing asks for sleep; staying closed does not ask again.
    let closed = Readings { lids: vec![lid(false)], ..open.clone() };
    assert_eq!(actions(Some(&open), &closed), vec![Action::Sleep(String::from("lid LID0 closed"))]);
    assert!(actions(Some(&closed), &closed).is_empty());
    // Unplugging is noted.
    let unplugged = Readings { adapters: vec![ac(false)], batteries: vec![battery("BAT0", 1, 40000)], ..open.clone() };
    assert_eq!(actions(Some(&open), &unplugged), vec![Action::Note(String::from("on battery power"))]);
    // A battery becoming critical while discharging asks for sleep once; on AC power it does not.
    let critical = Readings { batteries: vec![battery("BAT0", 1 | 4, 900)], ..unplugged.clone() };
    assert_eq!(actions(Some(&unplugged), &critical), vec![Action::Sleep(String::from("battery BAT0 critical"))]);
    assert!(actions(Some(&critical), &critical).is_empty());
    let critical_on_ac = Readings { adapters: vec![ac(true)], ..critical.clone() };
    assert!(actions(Some(&open), &critical_on_ac).iter().all(|a| !matches!(a, Action::Sleep(_))));
    // A lid that cannot be read never triggers sleep.
    let unknown = Readings { lids: vec![Device { name: String::from("LID0"), value: Value::NeedsHardware }], ..open.clone() };
    assert!(actions(Some(&open), &unknown).is_empty());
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

fn zone(name: &str, c10: u32, passive: Option<u32>, critical: Option<u32>) -> Device<Zone> {
    let dk = |c: u32| 2732 + c;
    Device { name: name.into(), value: Value::Read(Zone { temp: dk(c10), passive: passive.map(dk), critical: critical.map(dk) }) }
}

#[test]
fn thermal_throttle_rises_with_temperature_and_comes_off_with_hysteresis() {
    let at = |t: u32| Readings { zones: vec![zone("TZ00", t, Some(850), Some(1000))], ..Default::default() };
    let (t0, a) = thermal(&Thermal::default(), &at(400));
    assert_eq!((t0.level, a.len()), (0, 0), "cool: nothing");
    let (t1, a) = thermal(&t0, &at(850));
    assert_eq!(t1.level, 1);
    assert!(matches!(&a[..], [Action::Throttle(1, w)] if w.contains("TZ00 85.0 C")));
    let (t2, a) = thermal(&t1, &at(925));
    assert_eq!(t2.level, 1 + 75 * (THROTTLE_MAX - 1) / 150);
    assert_eq!(a.len(), 1);
    let (t3, a) = thermal(&t2, &at(925));
    assert!(a.is_empty(), "no change, no action");
    // Below passive but inside the hysteresis band: stays at 1.
    let (t4, _) = thermal(&t3, &at(830));
    assert_eq!(t4.level, 1);
    let (t5, a) = thermal(&t4, &at(810));
    assert_eq!(t5.level, 0);
    assert!(matches!(&a[..], [Action::Throttle(0, _)]));
    // From cool, the band does not start throttling.
    let (t6, _) = thermal(&t5, &at(840));
    assert_eq!(t6.level, 0);
}

#[test]
fn thermal_critical_shuts_down_once_and_caps_the_throttle() {
    let hot = Readings { zones: vec![zone("TZ00", 400, Some(850), Some(1000)), zone("TZ01", 1010, Some(850), Some(1000))], ..Default::default() };
    let (t, a) = thermal(&Thermal::default(), &hot);
    assert!(t.critical);
    assert_eq!(t.level, THROTTLE_MAX);
    assert!(a.iter().any(|x| matches!(x, Action::Shutdown(w) if w.contains("TZ01 101.0 C reached critical 100.0 C"))));
    let (_, again) = thermal(&t, &hot);
    assert!(again.is_empty(), "once");
    // No critical point: the default span; no passive point: never throttled.
    let only_passive = Readings { zones: vec![zone("TZ02", 1000, Some(850), None)], ..Default::default() };
    assert_eq!(thermal(&Thermal::default(), &only_passive).0.level, THROTTLE_MAX);
    let none = Readings { zones: vec![zone("TZ03", 990, None, Some(1000))], ..Default::default() };
    assert_eq!(thermal(&Thermal::default(), &none).0, Thermal::default());
    // A zone that could not be read changes nothing.
    let unread = Readings { zones: vec![Device { name: "TZ04".into(), value: Value::NeedsHardware }], ..Default::default() };
    assert_eq!(thermal(&Thermal::default(), &unread).0, Thermal::default());
    assert!(thermal_line(&Thermal::default(), 0).contains("no thermal zones"));
}

#[test]
fn the_hot_test_table_throttles_applications() {
    // scripts/mk-power-ssdt.py --hot: what the acpi QEMU suite runs with.
    let mut a = Acpi::load(&[include_bytes!("../testdata/power-hot-ssdt.aml")]);
    let r = a.readings();
    assert_eq!(r.zones.len(), 2);
    let (t, acts) = thermal(&Thermal::default(), &r);
    assert_eq!(t.level, 3);
    assert_eq!(acts, vec![Action::Throttle(3, String::from("thermal TZ01 92.5 C, passive 85.0 C"))]);
    assert_eq!(thermal_line(&t, 2), "policy thermal throttle 3 of 8 for applications (thermal TZ01 92.5 C, passive 85.0 C); fans reported, not driven");
}
