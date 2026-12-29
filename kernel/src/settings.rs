//! The system's settings as configd, their authority, last applied them.
use super::*;
use apppkg::updates::Auto;

use aurora_gfx::intl::{layout::Chosen, zones::{self, Zone}};

/// Local time offset from UTC in minutes, now: UTC+2 until configd, the authority for the system's settings, applies its
/// `timezone` (see `apply_setting`); then what the clocks of that zone say (`follow_zone`).
static TZ_MIN: core::sync::atomic::AtomicI64 = core::sync::atomic::AtomicI64::new(120);

pub fn tz_offset_min() -> i64 { TZ_MIN.load(Ordering::Relaxed) }

/// The time zone's name and its rule.
static ZONE: crate::klock::Mutex<(String, Zone)> = crate::klock::Mutex::new((String::new(), Zone::fixed(120)));

pub(crate) fn zone() -> (String, Zone) {
    let z = ZONE.lock();
    (if z.0.is_empty() { tz_text(tz_offset_min()) } else { z.0.clone() }, z.1)
}

/// The zone as a person reads it beside a time: `UTC+2`, or `Europe/Berlin, UTC+2`.
pub(crate) fn zone_text() -> String {
    let (name, _) = zone();
    let now = tz_text(tz_offset_min());
    if name == now { now } else { name + ", " + &now }
}

/// Once a second: the clocks of some zones change twice a year.
pub(crate) fn follow_zone(unix: u64) {
    let z = ZONE.lock().1;
    let now = z.offset(unix as i64) as i64;
    let was = TZ_MIN.swap(now, Ordering::Relaxed);
    if was != now {
        rtc::mark_clock_stale();
        klog!("[ ok ] clock: {} is {} now, it was {}", zone().0, tz_text(now), tz_text(was));
    }
}

/// Whether configd said so yet.
static TZ_SAID: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The time zone as programs find it in the clock page.
pub fn zone_for_programs() -> i64 { if TZ_SAID.load(Ordering::Acquire) { tz_offset_min() } else { proc::sysabi::timepage::ZONE_UNKNOWN } }

pub(crate) fn tz_text(m: i64) -> String { aurora_gfx::intl::tz_text(m as i32) }

/// The host name, as configd last applied it.
pub(crate) static HOSTNAME: crate::klock::Mutex<String> = crate::klock::Mutex::new(String::new());

pub(crate) fn hostname() -> String { let h = HOSTNAME.lock().clone(); if h.is_empty() { String::from("aurora") } else { h } }

/// Whether others on the network may find this computer by its name, and whether that or the name changed since the
/// network was told (`passes::network`).
static DISCOVERABLE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
pub(crate) static NAME_CHANGED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
pub(crate) fn discoverable() -> bool { DISCOVERABLE.load(Ordering::Relaxed) }
/// The name for the network, if it may have one.
pub(crate) fn network_name() -> Option<String> { discoverable().then(hostname) }

/// Whether the network sets the clock, and the server that is asked for the time.
static NETWORK_TIME: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static TIME_SERVER: crate::klock::Mutex<String> = crate::klock::Mutex::new(String::new());
pub(crate) fn time_server_name() -> String { TIME_SERVER.lock().clone() }
/// The server to ask for the time, if one is to be asked.
pub(crate) fn time_server() -> Option<String> { NETWORK_TIME.load(Ordering::Relaxed).then(time_server_name).filter(|s| !s.is_empty()) }

/// Where the list of updates is (a web address), if new versions come from a server.
static UPDATE_SERVER: crate::klock::Mutex<String> = crate::klock::Mutex::new(String::new());
pub(crate) fn update_server() -> Option<String> { Some(UPDATE_SERVER.lock().clone()).filter(|s| !s.is_empty()) }

/// What is installed without anybody asking (its place in `Auto::ALL`).
static AUTO_UPDATE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
pub(crate) fn auto_update() -> Auto { Auto::ALL.get(usize::from(AUTO_UPDATE.load(Ordering::Relaxed))).copied().unwrap_or_default() }

/// Every how many days all files of the system disk are read through; 0: not unasked.
static FILE_CHECK: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
const FILE_CHECKS: [(&str, u32); 3] = [("off", 0), ("weekly", 7), ("monthly", 30)];
pub(crate) fn file_check() -> u32 { FILE_CHECK.load(Ordering::Relaxed) }
pub(crate) fn file_check_name() -> &'static str { let d = file_check(); FILE_CHECKS.iter().find(|c| c.1 == d).map_or("off", |c| c.0) }

/// What people's programs may have together, as the setting says it.
pub(crate) fn program_memory() -> String { match crate::proc::set_memory() { 0 => String::from("auto"), n => format!("{n}") } }

/// The settings configd keeps for the system, and the longest value.
pub(crate) const SETTINGS: [&str; 11] = ["hostname", "locale", "keyboard", "timezone", "discoverable", "network-time", "time-server", "update-server", "auto-update", "file-check", "program-memory"];
pub(crate) const VALUE_MAX: usize = 96;
/// The least and the most MiB `program-memory` may say (as in configd).
const PROGRAM_MEMORY_MIN: u64 = 48;
const PROGRAM_MEMORY_MAX: u64 = 1 << 20;

/// Takes a setting from configd's `configd: apply <key> <value>` line. configd checked it; it is checked again.
pub(crate) fn apply_setting(r: &str) {
    let Some((k, v)) = r.split_once(' ') else { return };
    let changed = match k {
        "hostname" if !v.is_empty() && v.len() <= 32 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') => {
            let mut h = HOSTNAME.lock();
            let was = if h.is_empty() { String::from("aurora") } else { h.clone() };
            *h = String::from(v);
            NAME_CHANGED.store(true, Ordering::Release);
            was != v
        }
        "discoverable" if matches!(v, "on" | "off") => {
            let was = DISCOVERABLE.swap(v == "on", Ordering::Relaxed);
            NAME_CHANGED.store(true, Ordering::Release);
            was != (v == "on")
        }
        "network-time" if matches!(v, "on" | "off") => NETWORK_TIME.swap(v == "on", Ordering::Relaxed) != (v == "on"),
        "time-server" if netproto::ntp::server(v).is_some() && v.len() <= 64 => {
            let was = core::mem::replace(&mut *TIME_SERVER.lock(), String::from(v));
            !was.is_empty() && was != v
        }
        "auto-update" => match Auto::of(v) {
            Some(a) => { let was = AUTO_UPDATE.swap(a as u8, Ordering::Relaxed); if was != a as u8 { updateport::look_again(); } was != a as u8 }
            None => return,
        },
        "file-check" => match FILE_CHECKS.iter().find(|c| c.0 == v) { Some(&(_, days)) => FILE_CHECK.swap(days, Ordering::Relaxed) != days, None => return },
        "program-memory" => match (v, v.parse::<u64>()) {
            ("auto", _) => crate::proc::set_program_memory(0),
            (_, Ok(n)) if (PROGRAM_MEMORY_MIN..=PROGRAM_MEMORY_MAX).contains(&n) => crate::proc::set_program_memory(n),
            _ => return,
        },
        "update-server" if v == "none" || (v.len() <= VALUE_MAX && netproto::http::Url::parse(v).is_some()) => {
            let new = String::from(if v == "none" { "" } else { v });
            let was = core::mem::replace(&mut *UPDATE_SERVER.lock(), new.clone());
            was != new
        }
        "locale" => match aurora_gfx::intl::find(v) {
            Some(l) if l.tag == v => { let was = rtc::locale().tag != l.tag; if was { rtc::set_locale(&l); } was }
            _ => return,
        },
        // (The same ones in another order: the person went to the next meanwhile.)
        "keyboard" => match Chosen::parse(v) {
            Some(c) => {
                let now = crate::keyboard::chosen_layouts();
                let other = now.list().len() != c.list().len() || !c.list().iter().all(|l| now.has(*l));
                if other { crate::keyboard::choose_layouts(c); }
                other
            }
            None => return,
        },
        "timezone" => match zones::find(v) {
            Some(z) => {
                let was = zone().0;
                TZ_MIN.store(z.offset(rtc::unix() as i64) as i64, Ordering::Relaxed);
                *ZONE.lock() = (if v.contains('/') { String::from(v) } else { String::new() }, z);
                TZ_SAID.store(true, Ordering::Release);
                rtc::mark_clock_stale();
                was != zone().0
            }
            None => return,
        },
        _ => return,
    };
    if changed { klog!("[ ok ] config: {} {} (from configd)", k, v); }
}
