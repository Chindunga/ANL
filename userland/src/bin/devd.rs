//! devd - the device daemon: the one authority for restarting drivers started after boot (docs/DAEMONS.md).
//! Supervised by initd. When such a driver ends, the kernel tells devd (`ended <slot> <driver> <restarts so
//! far>`, a message from pid 0) and waits for its answer, a line `devd: restart <slot> <n>` (after a back-off of
//! 250 ms, doubling with each restart) or `devd: give-up <slot> <n>` (past `MAX` restarts). A driver that ran
//! for `STABLE_MS` since its last restart starts its count again. The drivers built into the kernel image (the
//! storage the system lives on) stay with the kernel, and the kernel decides by itself when devd is not running
//! or does not answer within 10 s.
//!
//! devd also matches devices that arrive after boot (PCI Express hot plug): the kernel sends `arrived <slot>
//! <vendor>:<device> <class><subclass><prog-if>` and devd answers `devd: bind <slot> <driver>` or `devd: none
//! <slot>`. The kernel checks the driver it names against that driver's signed identity before it binds it, so
//! devd chooses but cannot hand a device to a driver that does not fit it. Matching at boot stays in the kernel
//! (it runs before devd exists, and serves the disk devd itself is read from).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::*;
use aurora_userland::svc;
#[path = "../svcfile.rs"]
mod svcfile;

/// The display choices, one `display<N> <role>` line each, kept across restarts (the kernel's file service
/// lets devd, and only it, use this file).
const CHOICES: &str = "/etc/aura/displays";
const ROLES: [&str; 6] = ["extend", "extend-left", "extend-above", "extend-below", "mirror", "dark"];

/// A display role: one of `ROLES`, or one that extends the desktop beside another output (`extend-left-2`,
/// `extend-right-2`: a side, then the output, 1 to 15), either moved along the edge (`extend-p200`,
/// `extend-above-2-m64`: right or down, left or up; 1 to 4 digits). At most 24 characters, as the kernel takes names.
fn role_of(r: &str) -> Option<String> {
    let digits = |t: &str, most: usize| (t.len() <= most && t.bytes().all(|c| c.is_ascii_digit())).then(|| t.parse::<u16>().ok()).flatten().filter(|v| *v != 0);
    let placed = |r: &str| ROLES.contains(&r)
        || r.rsplit_once('-').is_some_and(|(b, n)| digits(n, 2).is_some_and(|n| n < 16) && ["extend-right", "extend-left", "extend-above", "extend-below"].contains(&b));
    let good = match r.rsplit_once('-').and_then(|(b, t)| Some((b, t.strip_prefix(['p', 'm'])?))) {
        Some((b, t)) => digits(t, 4).is_some() && b.starts_with("extend") && placed(b),
        None => placed(r),
    };
    good.then(|| String::from(r))
}

/// The choices saved before a restart.
fn load_choices() -> Vec<(String, String)> {
    let mut reply = alloc::vec![0u8; 512 + sysabi::FILE_CHUNK_MAX];
    let Ok(text) = svcfile::load(CHOICES, &mut reply) else { return Vec::new() };
    let mut out: Vec<(String, String)> = Vec::new();
    for l in core::str::from_utf8(&text).unwrap_or("").lines() {
        let mut w = l.split(' ');
        let (Some(k), Some(r)) = (w.next(), w.next()) else { continue };
        let Some(r) = role_of(r) else { continue };
        if k.starts_with("display") && k.len() <= 10 && out.len() < 16 { out.retain(|c| c.0 != k); out.push((String::from(k), r)); }
    }
    out
}

/// Writes the choices (said when it fails; they still hold until devd stops).
fn save_choices(chosen: &[(String, String)]) {
    let mut text = String::new();
    for (k, r) in chosen { text.push_str(k); text.push(' '); text.push_str(r); text.push('\n'); }
    let mut reply = alloc::vec![0u8; 512 + sysabi::FILE_CHUNK_MAX];
    match svcfile::store(CHOICES, "w", text.as_bytes(), &mut reply) {
        Ok(()) => Line::new().s("devd: display choices saved in ").s(CHOICES).say(),
        Err(e) => Line::new().s("devd: could not save the display choices in ").s(CHOICES).s(": ").s(&e).say(),
    }
}
heap!(64 * 1024);
entry!(main);

const MAX: u32 = 3;
const BACKOFF_MS: u64 = 250;
const STABLE_MS: u64 = 60_000;
/// Devices remembered (each driver's slot).
const SLOTS_MAX: usize = 64;

struct Slot { slot: String, count: u32, last: u64 }

/// One hot-plug match: (class, subclass, prog-if; 0xFF matches any prog-if), vendor (0 matches any), devices
/// (empty matches any), driver, what it is (with its article).
struct Hot { class: (u8, u8, u8), vendor: u16, devices: &'static [u16], drv: &'static str, what: &'static str }

/// Hot-plug drivers: which installed driver serves a device that arrives in a PCIe hot-plug slot after boot.
/// Mostly by class, as the drivers' packages declare (`Id::Compatible`); the MegaRAID driver speaks one
/// vendor's firmware interface, so it also names the cards.
const HOTPLUG: &[Hot] = &[
    Hot { class: (0x01, 0x08, 0x02), vendor: 0, devices: &[], drv: "nvme", what: "an NVMe drive" },
    Hot { class: (0x01, 0x06, 0x01), vendor: 0, devices: &[], drv: "ahci", what: "a SATA (AHCI) controller card" },
    Hot { class: (0x01, 0x04, 0xFF), vendor: 0x1000, devices: &[0x0060, 0x0078, 0x0079], drv: "megasas", what: "a MegaRAID SAS controller card" },
];

fn hot_match(ids: &str, c: (u8, u8, u8)) -> Option<&'static Hot> {
    let mut it = ids.split(':');
    let v = u16::from_str_radix(it.next()?, 16).ok()?;
    let d = u16::from_str_radix(it.next()?, 16).ok()?;
    HOTPLUG.iter().find(|h| h.class.0 == c.0 && h.class.1 == c.1 && (h.class.2 == 0xFF || h.class.2 == c.2)
        && (h.vendor == 0 || h.vendor == v) && (h.devices.is_empty() || h.devices.contains(&d)))
}

fn hex2(s: &str) -> Option<u8> { (s.len() == 2).then(|| u8::from_str_radix(s, 16).ok()).flatten() }

/// USB class drivers (class, subclass, protocol; 0xFF matches any): which one serves an interface. The kernel
/// checks the name devd gives against the class before the controller's driver sets the device up.
const USB: &[((u8, u8, u8), &str, &str)] = &[
    ((3, 1, 1), "hid-keyboard", "keyboard"),
    ((3, 0xFF, 0xFF), "hid-mouse", "pointing device"),
    ((8, 6, 0x50), "usb-storage", "storage device (SCSI, bulk-only)"),
    ((7, 1, 0xFF), "usb-printer", "printer"),
];

/// Disk drivers for drive bays (the bus a disk arrived on): which one serves it. The kernel checks the name
/// against the controller before it mounts the disk.
const BAYS: &[(&str, &str, &str)] = &[("sata", "sata-disk", "SATA disk"), ("sas", "sas-disk", "SAS disk")];

/// The answer for a disk that arrived in a drive bay (`key` is its name, e.g. sas3).
fn disk(key: &str, bus: &str, mib: &str, model: &str) {
    match BAYS.iter().find(|b| b.0 == bus) {
        Some((_, drv, what)) => {
            Line::new().s("devd: ").s(key).s(" (").s(model).s(", ").s(mib).s(" MiB) arrived in a drive bay: a ").s(what).s("; binding ").s(drv).say();
            Line::new().s("devd: bind ").s(key).s(" ").s(drv).say();
        }
        None => {
            Line::new().s("devd: ").s(key).s(" arrived on bus ").s(bus).s(", which has no disk driver").say();
            Line::new().s("devd: none ").s(key).say();
        }
    }
}

/// Field-replaceable server parts the BMC reports (redundant power supplies, cooling fans): (kind, role, what).
/// The role is how the kernel counts the part: power supplies toward power redundancy, fans toward cooling.
const PARTS: &[(&str, &str, &str)] = &[("psu", "psu", "a redundant power supply"), ("fan", "fan", "a cooling fan")];

/// The answer for a part put into a bay or slot: `key` its name ("PSU2"), `kind` psu or fan, `state` as the BMC
/// reads it (working, failed, without).
fn part(key: &str, kind: &str, state: &str) {
    match PARTS.iter().find(|p| p.0 == kind) {
        Some((_, role, what)) => {
            Line::new().s("devd: ").s(key).s(" put in (").s(state).s("): ").s(what).s("; binding ").s(role).say();
            Line::new().s("devd: bind ").s(key).s(" ").s(role).say();
        }
        None => {
            Line::new().s("devd: ").s(key).s(" is a ").s(kind).s(", which has no role").say();
            Line::new().s("devd: none ").s(key).say();
        }
    }
}

/// What a monitor connected to a display output shows, by its size: (smallest width, smallest height, role,
/// what it is). The kernel knows these roles: "extend" (the desktop grows onto it, right of the primary output;
/// the default; "extend-left", "extend-above" and "extend-below" place it on another side, as the user may
/// choose) and "mirror" (the desktop, at the monitor's size or the desktop's, whichever is smaller). The
/// kernel mirrors where it cannot extend (an output already extends the desktop, or the screen buffer has no
/// room). A monitor too small to show anything readable is left dark.
const DISPLAYS: &[(u32, u32, &str, &str)] = &[(320, 200, "extend", "a monitor")];

/// The answer for a monitor connected to output `key` ("display1"), `size` "WxH". A role the user chose for
/// that output (`display <n> extend|mirror|dark`, `chosen`) comes before the table's; a monitor too small is
/// left dark whatever was chosen.
fn display(key: &str, size: &str, chosen: &[(String, String)]) {
    let mut it = size.split('x');
    let w: u32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let h: u32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let mine = chosen.iter().find(|c| c.0 == key).map(|c| c.1.as_str());
    match DISPLAYS.iter().find(|d| w >= d.0 && h >= d.1) {
        Some((_, _, _, _)) if mine == Some("dark") => {
            Line::new().s("devd: ").s(key).s(" (").s(size).s(") connected; left dark, as chosen before").say();
            Line::new().s("devd: none ").s(key).say();
        }
        Some((_, _, role, what)) => {
            let (role, why) = match mine { Some(r) => (r, " (as chosen before)"), None => (*role, "") };
            Line::new().s("devd: ").s(key).s(" (").s(size).s(") connected: ").s(what).s("; binding ").s(role).s(why).say();
            Line::new().s("devd: bind ").s(key).s(" ").s(role).say();
        }
        None => {
            Line::new().s("devd: ").s(key).s(" (").s(size).s(") connected, too small to show the desktop; left dark").say();
            Line::new().s("devd: none ").s(key).say();
        }
    }
}

/// The user chose what output `key` shows (`display` shell call, through the kernel): remembered for the
/// monitors connected to it later, and answered at once for the one there now.
fn display_set(key: &str, role: &str, chosen: &mut Vec<(String, String)>) {
    let Some(role) = role_of(role) else {
        Line::new().s("devd: ").s(key).s(": ").s(role).s(" is not a display role; nothing changed").say();
        return;
    };
    chosen.retain(|c| c.0 != key);
    Line::new().s("devd: ").s(key).s(" set to ").s(&role).s(" by the user; kept for monitors connected to it").say();
    chosen.push((String::from(key), role.clone()));
    save_choices(chosen);
    if role == "dark" { Line::new().s("devd: none ").s(key).say(); } else { Line::new().s("devd: bind ").s(key).s(" ").s(&role).say(); }
}

/// The answer for a USB device that appeared at `key` (controller and port path).
fn usb(key: &str, ids: &str, class: &str) {
    let c = (class.len() == 6).then(|| Some((hex2(&class[0..2])?, hex2(&class[2..4])?, hex2(&class[4..6])?))).flatten();
    let fits = |m: (u8, u8, u8), c: (u8, u8, u8)| m.0 == c.0 && (m.1 == 0xFF || m.1 == c.1) && (m.2 == 0xFF || m.2 == c.2);
    match c.and_then(|c| USB.iter().find(|u| fits(u.0, c))) {
        Some((_, drv, what)) => {
            Line::new().s("devd: USB ").s(ids).s(" at ").s(key).s(" is a ").s(what).s("; binding ").s(drv).say();
            Line::new().s("devd: bind ").s(key).s(" ").s(drv).say();
        }
        None => {
            Line::new().s("devd: USB ").s(ids).s(" (class ").s(class).s(") at ").s(key).s(" has no driver").say();
            Line::new().s("devd: none ").s(key).say();
        }
    }
}

/// The answer for a device that arrived in `slot`.
fn arrived(slot: &str, ids: &str, class: &str) {
    let c = (class.len() == 6).then(|| Some((hex2(&class[0..2])?, hex2(&class[2..4])?, hex2(&class[4..6])?))).flatten();
    match c.and_then(|c| hot_match(ids, c)) {
        Some(h) => {
            Line::new().s("devd: ").s(ids).s(" in hot-plug slot ").s(slot).s(" is ").s(h.what).s("; binding ").s(h.drv).say();
            Line::new().s("devd: bind ").s(slot).s(" ").s(h.drv).say();
        }
        None => {
            Line::new().s("devd: ").s(ids).s(" (class ").s(class).s(") in hot-plug slot ").s(slot).s(" has no hot-plug driver").say();
            Line::new().s("devd: none ").s(slot).say();
        }
    }
}

fn main() -> i32 {
    heap_init();
    let init = parent() as u32;
    let mut slots: Vec<Slot> = Vec::new();
    // Only the display choices: whatever else the service account could reach, devd cannot.
    if unveil(CHOICES, sysabi::UNVEIL_READ | sysabi::UNVEIL_WRITE).and_then(|_| unveil_lock()).is_err() {
        say("devd: could not limit its paths; the display choices are not kept\n");
    }
    // Roles the user chose per display output: (key, role), as saved before a restart.
    let mut chosen = load_choices();
    if !chosen.is_empty() { Line::new().s("devd: ").u(chosen.len() as u64).s(" display choice(s) from ").s(CHOICES).say(); }
    // Restarts waiting for their back-off: (when, slot, number).
    let mut due: Vec<(u64, String, u32)> = Vec::new();
    if !svc::ready() { say("devd: could not reach init\n"); return 1; }
    Line::new().s("devd[").u(pid()).s("]: ready; decides restarts for drivers started after boot (at most ").u(MAX as u64).s(", backing off from ").u(BACKOFF_MS).s(" ms)").say();
    let mut b: svc::Buf = [0; 4 + sysabi::MSG_MAX];
    loop {
        let now = uptime_ms();
        // Restarts whose back-off is over.
        let mut i = 0;
        while i < due.len() {
            if due[i].0 <= now { let (_, s, n) = due.remove(i); Line::new().s("devd: restart ").s(&s).s(" ").u(n as u64).say(); } else { i += 1; }
        }
        let wait = due.iter().map(|d| d.0.saturating_sub(now)).min().unwrap_or(sysabi::MSG_FOREVER).max(1);
        let Ok((from, n)) = msg_recv_wait(&mut b, wait) else { continue };
        let msg = &b[4..4 + n];
        if from == init { let _ = svc::answer_ping(msg); continue; }
        if from != 0 { continue; }
        let Ok(t) = core::str::from_utf8(msg) else { continue };
        let mut w = t.split(' ');
        if t.starts_with("disk ") {
            let _ = w.next();
            if let (Some(key), Some(bus), Some(mib), Some(model)) = (w.next(), w.next(), w.next(), w.next()) { disk(key, bus, mib, model); }
            continue;
        }
        if t.starts_with("part ") {
            let _ = w.next();
            if let (Some(key), Some(kind), Some(state)) = (w.next(), w.next(), w.next()) { part(key, kind, state); }
            continue;
        }
        if t.starts_with("display ") {
            let _ = w.next();
            if let (Some(key), Some(size)) = (w.next(), w.next()) { display(key, size, &chosen); }
            continue;
        }
        if t.starts_with("displayset ") {
            let _ = w.next();
            if let (Some(key), Some(role)) = (w.next(), w.next()) { display_set(key, role, &mut chosen); }
            continue;
        }
        if t.starts_with("usb ") {
            let _ = w.next();
            if let (Some(key), Some(ids), Some(class)) = (w.next(), w.next(), w.next()) { usb(key, ids, class); }
            continue;
        }
        if t.starts_with("arrived ") {
            let _ = w.next();
            if let (Some(slot), Some(ids), Some(class)) = (w.next(), w.next(), w.next()) { arrived(slot, ids, class); }
            continue;
        }
        let (Some("ended"), Some(slot), Some(name), Some(so_far)) = (w.next(), w.next(), w.next(), w.next().and_then(|n| n.parse::<u32>().ok())) else { continue };
        let now = uptime_ms();
        let i = match slots.iter().position(|s| s.slot == slot) {
            Some(i) => i,
            None => {
                if slots.len() >= SLOTS_MAX { slots.remove(0); }
                // Not seen before (or devd restarted): take the kernel's count.
                slots.push(Slot { slot: String::from(slot), count: so_far, last: now });
                slots.len() - 1
            }
        };
        let s = &mut slots[i];
        if s.count > 0 && now.saturating_sub(s.last) >= STABLE_MS {
            Line::new().s("devd: ").s(name).s(" at ").s(slot).s(" ran ").u(now.saturating_sub(s.last) / 1000).s(" s since its last restart; its count starts again").say();
            s.count = 0;
        }
        if s.count >= MAX {
            Line::new().s("devd: give-up ").s(slot).s(" ").u(s.count as u64).say();
            Line::new().s("devd: ").s(name).s(" at ").s(slot).s(" ended after ").u(s.count as u64).s(" restarts; left stopped").say();
            continue;
        }
        s.count += 1;
        s.last = now;
        let delay = BACKOFF_MS << (s.count - 1).min(6);
        Line::new().s("devd: ").s(name).s(" at ").s(slot).s(" ended; restarting it in ").u(delay).s(" ms (restart ").u(s.count as u64).s(" of ").u(MAX as u64).s(")").say();
        if !due.iter().any(|d| d.1 == slot) { due.push((now + delay, String::from(slot), s.count)); }
    }
}
