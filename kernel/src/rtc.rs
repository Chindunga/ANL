//! The time of day. The machine's clock chip is read when the machine starts, wakes up and once a minute; in between
//! the kernel's timer carries it on ([`now`]), for the kernel and for programs alike.
use alloc::format;
use alloc::string::String;
use crate::arch::cpu::cmos as reg;

/// A moment by the calendar and the clock; read from the chip it is in UTC.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Time { pub year: i64, pub month: i64, pub day: i64, pub hour: i64, pub minute: i64, pub second: i64 }

/// The chip's clock. It moves on while it is read, so it is read until it says the same twice.
pub fn read() -> Time {
    let mut last = read_once();
    for _ in 0..4 {
        let now = read_once();
        if now == last { break; }
        last = now;
    }
    last
}

/// Now, in seconds since 1970 (UTC). Before the timer runs it comes from the chip.
pub fn unix() -> u64 { match crate::proc::unix_now() { 0 => read().epoch(), t => t } }
/// Now, in UTC.
pub fn now() -> Time { Time::at(unix()) }
/// Now, by the clocks where the machine is.
pub fn local() -> Time { now().with_offset(crate::tz_offset_min()) }

/// The timer's clock may be this far from the chip's before it is set by it: reading the two takes a moment, and either
/// may be about to go on to the next second.
const APART_S: u64 = 1;
const EVERY_MS: u64 = 60_000;

/// Sets the kernel's clock by the chip's when they differ, once a minute or `at_once` (the timer stands still while the
/// machine sleeps, and a virtual machine may miss some of its interrupts).
pub fn follow_chip(at_once: bool) {
    use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static NEXT: AtomicU64 = AtomicU64::new(EVERY_MS);
    let ms = crate::arch::idt::TICKS.load(Relaxed) * 10;
    if !at_once && ms < NEXT.load(Relaxed) { return; }
    NEXT.store(ms + EVERY_MS, Relaxed);
    let (chip, ours) = (read().epoch(), unix());
    if chip.abs_diff(ours) <= APART_S { return; }
    crate::proc::set_boot_unix(chip);
    klog!("[ ok ] clock: set {} s {} by the machine's clock", chip.abs_diff(ours), if chip > ours { "forward" } else { "back" });
}

/// Sets the clock, and the chip with it: the kernel's count of milliseconds was 0 at `start_ms` since 1970. Answers how
/// many milliseconds forward that is.
pub fn set(start_ms: u64) -> i64 {
    let was = crate::proc::set_boot_ms(start_ms);
    // The chip counts whole seconds: the nearest one.
    let now = Time::at((start_ms + crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed) * 10 + 500) / 1000);
    if read() != now { write(&now); }
    mark_clock_stale();
    start_ms as i64 - was as i64
}

/// Puts a time (UTC) into the chip, written the way it keeps it: in decimal digits or not, with 12 or 24 hours.
fn write(t: &Time) {
    use crate::arch::cpu::cmos_w;
    let b = reg(0x0B);
    let v = |v: i64| if b & 0x04 == 0 { (v / 10 << 4 | v % 10) as u8 } else { v as u8 };
    let hour = if b & 0x02 != 0 { v(t.hour) } else { v((t.hour + 11) % 12 + 1) | if t.hour >= 12 { 0x80 } else { 0 } };
    let weekday = (days_from_civil(t.year, t.month, t.day) + 4).rem_euclid(7) + 1; // 1 for Sunday
    // The chip does not count while it is written (bit 7).
    cmos_w(0x0B, b | 0x80);
    for (r, x) in [(0x00, v(t.second)), (0x02, v(t.minute)), (0x04, hour), (0x06, v(weekday)), (0x07, v(t.day)), (0x08, v(t.month)), (0x09, v(t.year % 100))] { cmos_w(r, x); }
    cmos_w(0x0B, b & !0x80);
}

fn read_once() -> Time {
    // Wait for any update in progress to finish.
    let mut n = 0;
    while reg(0x0A) & 0x80 != 0 && n < 1_000_000 { n += 1; }
    let b = reg(0x0B);
    let bcd = |v: u8| if b & 0x04 == 0 { ((v >> 4) * 10 + (v & 0x0F)) as i64 } else { v as i64 };
    let mut hour_raw = reg(0x04);
    let pm = hour_raw & 0x80 != 0;
    hour_raw &= 0x7F;
    let mut hour = bcd(hour_raw);
    if b & 0x02 == 0 { hour %= 12; if pm { hour += 12; } }
    Time { year: 2000 + bcd(reg(0x09)), month: bcd(reg(0x08)), day: bcd(reg(0x07)), hour, minute: bcd(reg(0x02)), second: bcd(reg(0x00)) }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

impl Time {
    /// `unix` seconds since 1970, in UTC.
    pub fn at(unix: u64) -> Time {
        let (days, s) = ((unix / 86_400) as i64, (unix % 86_400) as i64);
        let (year, month, day) = civil_from_days(days);
        Time { year, month, day, hour: s / 3600, minute: s / 60 % 60, second: s % 60 }
    }
    pub fn with_offset(&self, minutes: i64) -> Time {
        let total = days_from_civil(self.year, self.month, self.day) * 1440 + self.hour * 60 + self.minute + minutes;
        let (days, mins) = (total.div_euclid(1440), total.rem_euclid(1440));
        let (y, m, d) = civil_from_days(days);
        Time { year: y, month: m, day: d, hour: mins / 60, minute: mins % 60, second: self.second }
    }
    pub fn iso(&self) -> String {
        format!("{:04}-{:02}-{:02} {:02}:{:02}", self.year, self.month, self.day, self.hour, self.minute)
    }
    /// The top bar's clock, written the way the system locale writes dates (`locale` in the shell).
    pub fn bar(&self) -> String {
        let wd = (days_from_civil(self.year, self.month, self.day) + 3).rem_euclid(7) as u32;
        locale().bar_clock(wd, self.day as u32, self.month as u32, self.hour as u32, self.minute as u32)
    }
}

/// The system locale (an index into `intl::LOCALES`); English (UK) formats until `locale` changes it.
static LOCALE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(usize::MAX);
pub fn locale() -> aurora_gfx::intl::Locale {
    use aurora_gfx::intl;
    match LOCALE.load(core::sync::atomic::Ordering::Relaxed) {
        usize::MAX => intl::find("en-GB").unwrap_or(intl::DEFAULT),
        i => intl::LOCALES.get(i).copied().unwrap_or(intl::DEFAULT),
    }
}
static STALE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
pub fn set_locale(l: &aurora_gfx::intl::Locale) { LOCALE.store(l.index(), core::sync::atomic::Ordering::Relaxed); STALE.store(true, core::sync::atomic::Ordering::Relaxed); }
/// The time zone changed: the bar clock is written again at once.
pub fn mark_clock_stale() { STALE.store(true, core::sync::atomic::Ordering::Relaxed); }
/// True once after the locale changed: the bar clock is written again without waiting for the next minute.
pub fn clock_stale() -> bool { STALE.swap(false, core::sync::atomic::Ordering::Relaxed) }

impl Time {
    /// Seconds since 1970-01-01, by whichever clock this is the time of.
    pub fn epoch(&self) -> u64 { (days_from_civil(self.year, self.month, self.day) * 86_400 + self.hour * 3600 + self.minute * 60 + self.second).max(0) as u64 }
}
