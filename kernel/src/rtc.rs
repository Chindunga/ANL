//! CMOS real-time clock.
use alloc::format;
use alloc::string::String;
use x86_64::instructions::port::Port;

pub struct Time { pub year: i64, pub month: i64, pub day: i64, pub hour: i64, pub minute: i64 }

fn reg(r: u8) -> u8 {
    unsafe { Port::<u8>::new(0x70).write(r); Port::<u8>::new(0x71).read() }
}

pub fn read() -> Time {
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
    Time { year: 2000 + bcd(reg(0x09)), month: bcd(reg(0x08)), day: bcd(reg(0x07)), hour, minute: bcd(reg(0x02)) }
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
    pub fn with_offset(&self, minutes: i64) -> Time {
        let total = days_from_civil(self.year, self.month, self.day) * 1440 + self.hour * 60 + self.minute + minutes;
        let (days, mins) = (total.div_euclid(1440), total.rem_euclid(1440));
        let (y, m, d) = civil_from_days(days);
        Time { year: y, month: m, day: d, hour: mins / 60, minute: mins % 60 }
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
    /// Seconds since 1970-01-01 (minute resolution) - AuraFS timestamps.
    pub fn epoch(&self) -> u64 {
        let (y, m) = if self.month <= 2 { (self.year - 1, self.month + 9) } else { (self.year, self.month - 3) };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * m + 2) / 5 + self.day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146097 + doe - 719468;
        (days * 86400 + self.hour * 3600 + self.minute * 60).max(0) as u64
    }
}
