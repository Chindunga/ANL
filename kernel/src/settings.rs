//! The system's settings as configd, their authority, last applied them.
use super::*;

/// Local time offset from the RTC's UTC in minutes: UTC+2 until configd, the authority for the system's
/// settings, applies its `timezone` (see `apply_setting`).
pub(crate) static TZ_MIN: core::sync::atomic::AtomicI64 = core::sync::atomic::AtomicI64::new(120);

pub fn tz_offset_min() -> i64 { TZ_MIN.load(Ordering::Relaxed) }

/// Whether configd said so yet.
static TZ_SAID: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The time zone as programs find it in the clock page.
pub fn zone_for_programs() -> i64 { if TZ_SAID.load(Ordering::Acquire) { tz_offset_min() } else { proc::sysabi::timepage::ZONE_UNKNOWN } }

pub(crate) fn tz_text(m: i64) -> String {
    match m { 0 => String::from("UTC"), m if m % 60 == 0 => format!("UTC{:+}", m / 60), m => format!("UTC{}{}:{:02}", if m < 0 { '-' } else { '+' }, m.abs() / 60, m.abs() % 60) }
}

/// The host name, as configd last applied it.
pub(crate) static HOSTNAME: crate::klock::Mutex<String> = crate::klock::Mutex::new(String::new());

pub(crate) fn hostname() -> String { let h = HOSTNAME.lock().clone(); if h.is_empty() { String::from("aurora") } else { h } }

/// The settings configd keeps for the system (`hostname`, `locale`, `timezone`).
pub(crate) const SETTINGS: [&str; 3] = ["hostname", "locale", "timezone"];

/// Takes a setting from configd's `configd: apply <key> <value>` line. configd checked it; it is checked again.
pub(crate) fn apply_setting(r: &str) {
    let Some((k, v)) = r.split_once(' ') else { return };
    let changed = match k {
        "hostname" if !v.is_empty() && v.len() <= 32 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') => {
            let mut h = HOSTNAME.lock();
            let was = if h.is_empty() { String::from("aurora") } else { h.clone() };
            *h = String::from(v);
            was != v
        }
        "locale" => match aurora_gfx::intl::find(v) {
            Some(l) if l.tag == v => { let was = rtc::locale().tag != l.tag; if was { rtc::set_locale(&l); } was }
            _ => return,
        },
        "timezone" => match aurora_gfx::intl::tz_minutes(v) {
            Some(m) => { let was = TZ_MIN.swap(m as i64, Ordering::Relaxed) != m as i64; if was { rtc::mark_clock_stale(); } TZ_SAID.store(true, Ordering::Release); was }
            None => return,
        },
        _ => return,
    };
    if changed { klog!("[ ok ] config: {} {} (from configd)", k, v); }
}
