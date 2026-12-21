//! `hwcheck`: the hardware validation run (roadmap 9.2). Checks each category of the hardware matrix on the
//! machine it runs on, through the same shell calls a user has, and writes a report to submit with the
//! machine's entry in docs/HARDWARE-MATRIX.md.
//!
//! Every category ends as PASS, FAIL, ABSENT (the machine has no such device) or MANUAL (a person has to look
//! or listen; the report says what to check). The report names the machine by its CPU, firmware tables and
//! PCI ids; it holds no disk serial numbers, network addresses beyond the link state, or user data.
//!
//! It is an app package (`pkg install hwcheck`) declaring system.info, network and files.write, so it runs with
//! exactly those rights. It cannot put the machine to sleep: for the suspend category the report asks the
//! person to run `power sleep 10` and then `run hwcheck` again (lifecycle must still pass).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use aurora_userland::*;

heap!(256 * 1024);
entry!(main);

const SYS: u8 = 0x40;
const UP: u8 = 0x42;
const TIME: u8 = 0x43;
const SYNC: u8 = 0x46;
const READ: u8 = 0x13;
const PUT: u8 = 0x16;
const DROP: u8 = 0x18;
const DEVICES: u8 = 0x70;
const DRIVES: u8 = 0x71;
const USB: u8 = 0x72;
const NET: u8 = 0x73;
const POWER: u8 = 0x74;
const CPU: u8 = 0x75;
const DRIVERS: u8 = 0x79;
const DISPLAY: u8 = 0x7f;

/// One shell call: (home folder, lines, error). Style bytes are stripped; an error line starts with byte 3.
fn call(id: u8, args: &[&str]) -> (String, Vec<String>, bool) {
    let mut req = Vec::with_capacity(64);
    req.push(id);
    for a in args { req.push(0); req.extend_from_slice(a.as_bytes()); }
    let mut out = alloc::vec![0u8; 32 * 1024];
    let n = match call_result(&req, &mut out) { Ok(n) => n, Err(_) => return (String::new(), Vec::new(), true) };
    let t = &out[..n];
    let Some(z) = t.iter().position(|&b| b == 0) else { return (String::new(), Vec::new(), true) };
    let head: Vec<&str> = core::str::from_utf8(&t[..z]).unwrap_or("").split('\n').collect();
    let home = head.get(2).copied().unwrap_or("").to_string();
    let body = core::str::from_utf8(&t[z + 1..]).unwrap_or("");
    let err = body.as_bytes().first() == Some(&3);
    let lines = body.lines().map(|l| l.chars().filter(|c| (*c as u32) >= 0x20).collect::<String>()).collect();
    (home, lines, err)
}

#[derive(Clone, Copy, PartialEq)]
enum R { Pass, Fail, Absent, Manual }
impl R { fn s(self) -> &'static str { match self { R::Pass => "PASS", R::Fail => "FAIL", R::Absent => "ABSENT", R::Manual => "MANUAL" } } }

struct Report { lines: Vec<String>, counts: [u32; 4] }
impl Report {
    fn add(&mut self, cat: &str, r: R, detail: &str) {
        self.counts[r as usize] += 1;
        let l = format!("{:<12} {:<6} {}", cat, r.s(), detail);
        Line::new().s("hwcheck: ").s(&l).say();
        self.lines.push(l);
    }
    fn info(&mut self, l: String) { Line::new().s("hwcheck: ").s(&l).say(); self.lines.push(l); }
}

fn find<'a>(lines: &'a [String], word: &str) -> Option<&'a String> { lines.iter().find(|l| l.contains(word)) }

/// The power verdict from the declared devices and acpid's readings: ABSENT with nothing declared, FAIL for
/// a reading out of range (a charge over 100 %, a temperature below -20 C or over 120 C), PASS when every
/// device was read, MANUAL when some could not be read (behind the embedded controller, say).
fn power_verdict(devline: &str, acpi: &[String]) -> (R, String) {
    if devline.contains("no thermal zones, no batteries") && !acpi.iter().any(|l| l.starts_with("battery") || l.starts_with("thermal")) {
        return (R::Absent, devline.to_string());
    }
    let readings: Vec<&String> = acpi.iter().filter(|l| !l.starts_with("summary") && !l.starts_with("problem")).collect();
    if readings.is_empty() || acpi.iter().any(|l| l.starts_with("no readings")) {
        return (R::Manual, format!("{}; no readings from acpid", devline));
    }
    for l in &readings {
        let w: Vec<&str> = l.split_whitespace().collect();
        if w.first() == Some(&"battery") {
            if let Some(p) = w.get(2).and_then(|x| x.strip_suffix('%')).and_then(|x| x.parse::<u32>().ok()) { if p > 100 { return (R::Fail, format!("{}: impossible charge", l)); } }
        }
        if w.first() == Some(&"thermal") {
            if let Some(t) = w.get(2).and_then(|x| x.split('.').next()).and_then(|x| x.parse::<i32>().ok()) { if !(-20..=120).contains(&t) { return (R::Fail, format!("{}: impossible temperature", l)); } }
        }
    }
    let unread = readings.iter().filter(|l| l.contains("not read") || l.contains("could not be read")).count();
    let summary = acpi.iter().find(|l| l.starts_with("summary")).map(|l| l.trim_start_matches("summary ").to_string()).unwrap_or_default();
    if unread > 0 { (R::Manual, format!("{} of {} reading(s) need hardware acpid cannot reach; {}", unread, readings.len(), summary)) }
    else { (R::Pass, format!("{} reading(s) in range; {}", readings.len(), summary)) }
}

fn main() -> i32 {
    heap_init();
    let mut r = Report { lines: Vec::new(), counts: [0; 4] };
    r.info(String::from("AuroraOS physical hardware validation report (hwcheck 2)"));
    let (_, clock, _) = call(TIME, &[]);
    if let Some(l) = clock.first() { r.info(format!("started      {}", l.trim())); }

    // Identity: CPU model, firmware tables, the PCI functions by id.
    let (home, cpu, _) = call(CPU, &[]);
    for k in ["model", "vendor", "cores", "hypervisor"] { if let Some(l) = find(&cpu, k) { r.info(format!("machine      {}", l.trim())); } }
    let (_, sys, _) = call(SYS, &[]);
    for l in &sys { r.info(format!("system       {}", l.trim())); }
    let (_, devs, _) = call(DEVICES, &[]);
    for l in devs.iter().skip(1) { r.info(format!("pci          {}", l.trim())); }

    // Boot: we are running; uptime and the kernel log's failures.
    let (_, up, _) = call(UP, &[]);
    r.add("boot", R::Pass, up.first().map(|s| s.trim()).unwrap_or("booted"));

    // Device lifecycle: nothing failed, no disallowed moves.
    match devs.iter().find(|l| l.contains("lifecycle:")) {
        Some(l) if l.contains(" 0 not allowed") && !l.contains("failed") => r.add("lifecycle", R::Pass, l.trim()),
        Some(l) => r.add("lifecycle", R::Fail, l.trim()),
        None => r.add("lifecycle", R::Fail, "no lifecycle summary"),
    }

    // Display: a mode is set; whether it looks right is for a person.
    let (_, disp, _) = call(DISPLAY, &[]);
    for l in &disp { r.info(format!("display-info {}", l.trim())); }
    match disp.iter().find(|l| l.trim().split(|c: char| c == ',' || c == ' ').next().is_some_and(|w| w.contains('x') && w.chars().next().is_some_and(|c| c.is_ascii_digit()))) {
        Some(l) => r.add("display", R::Manual, &format!("{}; check the picture is sharp, the right size and not flickering", l.trim())),
        None => r.add("display", R::Fail, "no display mode reported"),
    }

    // Input: a keyboard and a pointer driver serve their devices.
    let (_, usb, _) = call(USB, &[]);
    let (_, drv, _) = call(DRIVERS, &[]);
    for l in &drv { r.info(format!("driver       {}", l.trim())); }
    let running = |name: &str| drv.iter().any(|l| l.trim_start().starts_with(name) && l.contains("running"));
    let kbd = usb.iter().any(|l| l.contains("keyboard")) || running("ps2");
    let mouse = usb.iter().any(|l| l.contains("mouse")) || running("ps2");
    r.add("input", if kbd && mouse { R::Manual } else if kbd || mouse { R::Fail } else { R::Absent },
        &format!("keyboard {}, pointer {}; type and move the pointer to check", if kbd { "found" } else { "missing" }, if mouse { "found" } else { "missing" }));

    // Storage: write, read back, sync and remove a file in the home folder; drive health.
    // In its own data folder, which an app may always write.
    let path = format!("{}/Library/Application Support/hwcheck/probe", home.trim_end_matches('/'));
    let text = "hwcheck storage probe 0123456789";
    let (_, _, e1) = call(PUT, &[&path, text]);
    let (_, back, e2) = call(READ, &[&path]);
    let (_, _, e3) = call(SYNC, &[]);
    let (_, _, e4) = call(DROP, &[&path]);
    let same = back.iter().any(|l| l.contains(text));
    let (_, health, _) = call(DRIVES, &["health"]);
    // Keep only aggregate health in the report; drive serials and other identifiers are deliberately omitted.
    let bad = health.iter().filter(|l| l.contains("SMART failed") || l.contains("critical")).count();
    r.add("storage", if !e1 && !e2 && !e3 && !e4 && same && bad == 0 { R::Pass } else { R::Fail },
        &format!("write/read/sync/remove {}; {} drive(s) report a health problem", if same && !e1 && !e3 && !e4 { "ok" } else { "failed" }, bad));

    // USB: a host controller and what it enumerated.
    let hosts = usb.iter().filter(|l| l.contains("(USB")).count();
    let devices = usb.iter().filter(|l| l.trim_start().split("  ").next().is_some_and(|w| w.len() == 9 && w.as_bytes()[4] == b':')).count();
    r.add("usb", if hosts == 0 { R::Absent } else if devices > 0 { R::Pass } else { R::Manual },
        &format!("{} host controller(s), {} device(s) enumerated{}", hosts, devices, if devices == 0 { "; plug a device in and run again" } else { "" }));

    // Network: link and an address.
    let (_, net, nerr) = call(NET, &[]);
    let link = net.iter().any(|l| l.contains("link up"));
    let addr = net.iter().any(|l| l.trim_start().starts_with("inet"));
    r.add("network", if nerr || net.is_empty() { R::Absent } else if link && addr { R::Pass } else { R::Fail },
        net.first().map(|s| s.trim()).unwrap_or("no network device"));

    // Audio: the sound driver runs; hearing it is for a person.
    let snd = drv.iter().find(|l| l.trim_start().starts_with("hda"));
    match snd {
        Some(l) if l.contains("running") => r.add("audio", R::Manual, "hda driver running; play a sound (`player`) and listen"),
        Some(_) => r.add("audio", R::Fail, "hda driver not running"),
        None => r.add("audio", R::Absent, "no sound controller driven"),
    }

    // Power: battery, thermal, fans; S3.
    let (_, pw, _) = call(POWER, &["status"]);
    let devline = find(&pw, "devices").map(|s| s.trim().to_string()).unwrap_or_default();
    // acpid's readings ("acpi     battery BAT0 75% discharging, ..."), from the firmware's AML.
    let acpi: Vec<String> = pw.iter().filter_map(|l| l.trim().strip_prefix("acpi").map(|x| x.trim().to_string())).collect();
    for l in &acpi { r.info(format!("power        {}", l)); }
    let (verdict, detail) = power_verdict(&devline, &acpi);
    r.add("power", verdict, &detail);
    let s3 = pw.iter().any(|l| l.contains("ACPI S3"));
    if !s3 { r.add("suspend", R::Absent, "ACPI S3 not offered by the firmware"); }
    else { r.add("suspend", R::Manual, "S3 offered; run `power sleep 10`, then `run hwcheck` again: lifecycle must still pass"); }

    r.info(String::from("review        Confirm display sharpness/flicker, keyboard and pointer operation, and audible sound."));
    if s3 { r.info(String::from("review        If safe, run `power sleep 10`, wake the PC, then run `run hwcheck` again and compare lifecycle.")); }
    r.info(String::from("review        Keep this report with the matching installer SHA-256 and diagnostic serial log."));
    let c = r.counts;
    r.info(format!("summary      {} pass, {} fail, {} absent, {} to check by hand", c[0], c[1], c[2], c[3]));
    let report = format!("{}/hwcheck-report.txt", home.trim_end_matches('/'));
    let (_, _, e) = call(PUT, &[&report, &r.lines.join("\n")]);
    let _ = call(SYNC, &[]);
    Line::new().s("hwcheck: report ").s(if e { "could not be saved" } else { "saved to " }).s(if e { "" } else { &report }).say();
    if c[1] > 0 { 1 } else { 0 }
}
