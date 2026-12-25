//! Calendar jobs (`[timer] at`): on which days, at what time, and when that is next. A unit's days and times are those
//! of the clock on the wall; moments are in UTC, in seconds since 1970, the kernel's clock. `zone` is how many seconds
//! the wall is ahead of UTC.

use alloc::format;
use alloc::string::String;

pub const DAY_S: u64 = 86_400;
/// How long after it may run a job starts that missed its time: the start of the machine comes first.
pub const CATCH_UP_S: u64 = 30;
/// Weekdays as units name them; bit 0 of [`Calendar::days`] is Monday.
pub const WEEKDAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/// A time of day, on every day, on some weekdays, or on one day of each month.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Calendar {
    /// Seconds into the day.
    pub at: u32,
    /// Weekdays, one bit each; 0: not by weekday.
    pub days: u8,
    /// Day of the month, 1 to 31; 0: not by day of the month. A shorter month has its last day instead.
    pub day: u8,
    /// A run missed because the machine was off, or because the run before took too long, is made up for: once,
    /// however many were missed.
    pub catch_up: bool,
}

/// Year, month and day of the month of a day counted from 1970-01-01.
pub fn civil(day: u64) -> (u64, u8, u8) {
    // In years that start in March, a leap day is the last day of its year.
    let z = day + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (month <= 2) as u64, month as u8, (doy - (153 * mp + 2) / 5 + 1) as u8)
}

fn month_days(year: u64, month: u8) -> u8 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `2026-12-28 03:30` on the wall at `t`, with seconds where there are some.
pub fn stamp(t: u64, zone: i64) -> String {
    let s = t.saturating_add_signed(zone);
    let (y, m, d) = civil(s / DAY_S);
    let t = s % DAY_S;
    let sec = if t % 60 == 0 { String::new() } else { format!(":{:02}", t % 60) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}{}", y, m, d, t / 3600, t / 60 % 60, sec)
}

/// `UTC`, `UTC+2`, `UTC-9:30`.
pub fn zone_name(zone: i64) -> String {
    let m = zone / 60;
    let min = if m % 60 == 0 { String::new() } else { format!(":{:02}", m.abs() % 60) };
    if m == 0 { String::from("UTC") } else { format!("UTC{}{}{}", if m < 0 { '-' } else { '+' }, m.abs() / 60, min) }
}

impl Calendar {
    /// The first run after `t`, strictly.
    pub fn next(&self, t: u64, zone: i64) -> u64 { self.next_on_wall(t.saturating_add_signed(zone)).saturating_add_signed(-zone) }
    /// The last run at `t` or before.
    pub fn last(&self, t: u64, zone: i64) -> u64 { self.last_on_wall(t.saturating_add_signed(zone)).saturating_add_signed(-zone) }

    fn on(&self, day: u64) -> bool {
        if self.days != 0 { return self.days >> ((day + 3) % 7) & 1 == 1; }
        if self.day != 0 { let (y, m, d) = civil(day); return d == self.day.min(month_days(y, m)); }
        true
    }

    fn next_on_wall(&self, t: u64) -> u64 {
        let first = t / DAY_S + (t % DAY_S >= self.at as u64) as u64;
        // Two of the same day of the month are at most 31 days apart.
        let day = (first..first + 32).find(|d| self.on(*d)).unwrap_or(first);
        day * DAY_S + self.at as u64
    }

    fn last_on_wall(&self, t: u64) -> u64 {
        let Some(from) = (t / DAY_S).checked_sub((t % DAY_S < self.at as u64) as u64) else { return 0 };
        (from.saturating_sub(31)..=from).rev().find(|d| self.on(*d)).map_or(0, |d| d * DAY_S + self.at as u64)
    }
}

/// `daily at 03:30`, `mon, thu at 03:30`, `day 31 of the month at 03:30`.
impl core::fmt::Display for Calendar {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.days != 0 {
            let mut first = true;
            for (_, d) in WEEKDAYS.iter().enumerate().filter(|(i, _)| self.days >> i & 1 == 1) {
                write!(f, "{}{}", if first { "" } else { ", " }, d)?;
                first = false;
            }
        } else if self.day != 0 {
            write!(f, "day {} of the month", self.day)?;
        } else {
            f.write_str("daily")?;
        }
        write!(f, " at {:02}:{:02}", self.at / 3600, self.at / 60 % 60)?;
        if self.at % 60 != 0 { write!(f, ":{:02}", self.at % 60)?; }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-25, a Friday.
    const XMAS: u64 = 20_812 * DAY_S;

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_812), (2026, 12, 25));
        assert_eq!(civil(11_016), (2000, 2, 29));
        assert_eq!(civil(11_017), (2000, 3, 1));
        assert_eq!(stamp(XMAS + 12_600, 0), "2026-12-25 03:30");
        assert_eq!(stamp(XMAS + 86_399, 0), "2026-12-25 23:59:59");
        // Every day of 130 years follows the one before.
        let mut was = civil(0);
        for d in 1..47_482 {
            let is = civil(d);
            let next = if was.2 < month_days(was.0, was.1) { (was.0, was.1, was.2 + 1) } else if was.1 < 12 { (was.0, was.1 + 1, 1) } else { (was.0 + 1, 1, 1) };
            assert_eq!(is, next);
            was = is;
        }
    }

    #[test]
    fn runs() {
        let at = 3 * 3600 + 30 * 60;
        let t = at as u64;
        let daily = Calendar { at, ..Calendar::default() };
        assert_eq!(daily.next(XMAS, 0), XMAS + t);
        assert_eq!(daily.next(XMAS + t, 0), XMAS + DAY_S + t, "strictly after");
        assert_eq!(daily.last(XMAS + t, 0), XMAS + t);
        assert_eq!(daily.last(XMAS, 0), XMAS - DAY_S + t);
        // Monday and Thursday: from a Friday that is in 3 days, and was yesterday.
        let week = Calendar { at, days: 0b1001, ..Calendar::default() };
        assert_eq!(week.next(XMAS, 0), XMAS + 3 * DAY_S + t);
        assert_eq!(week.last(XMAS, 0), XMAS - DAY_S + t);
        assert_eq!(week.to_string(), "mon, thu at 03:30");
        // The 31st: the last day of a shorter month.
        let month = Calendar { at, day: 31, ..Calendar::default() };
        let mut s = XMAS;
        let mut got = Vec::new();
        for _ in 0..4 { s = month.next(s, 0); got.push(stamp(s, 0)); }
        assert_eq!(got, ["2026-12-31 03:30", "2027-01-31 03:30", "2027-02-28 03:30", "2027-03-31 03:30"]);
        assert_eq!(stamp(month.last(XMAS, 0), 0), "2026-11-30 03:30");
        assert_eq!(month.to_string(), "day 31 of the month at 03:30");
        // Before the first run there ever was.
        assert_eq!(daily.last(10, 0), 0);
        // `last` and `next` meet, whatever the calendar.
        for c in [daily, week, month, Calendar { at: 86_399, day: 29, ..Calendar::default() }, Calendar { days: 1, ..Calendar::default() }] {
            for t in (XMAS..XMAS + 500 * DAY_S).step_by(40_000) {
                let n = c.next(t, 0);
                assert!(n > t && c.last(t, 0) <= t);
                assert_eq!(c.last(n, 0), n);
                assert_eq!(c.last(n - 1, 0), c.last(t, 0));
            }
        }
    }

    #[test]
    fn a_unit_means_the_clock_on_the_wall() {
        // 12:00 UTC on Friday: 14:00 in Berlin, 07:00 in New York, and Saturday 01:00 in Auckland.
        let noon = XMAS + DAY_S / 2;
        let at = |h: u64| XMAS + h * 3600;
        let c = Calendar { at: 3 * 3600, days: 1 << 5, ..Calendar::default() }; // Saturday at 03:00
        assert_eq!(c.next(noon, 2 * 3600), at(25));
        assert_eq!(c.next(noon, -5 * 3600), at(32));
        assert_eq!(c.next(noon, 13 * 3600), at(14));
        assert_eq!(stamp(at(14), 13 * 3600), "2026-12-26 03:00");
        assert_eq!(c.last(at(14), 13 * 3600), at(14));
        assert_eq!(c.last(at(14) - 1, 13 * 3600), at(14) - 7 * DAY_S);
        // The last of the month there is not the last of the month here.
        let m = Calendar { at: 3600, day: 31, ..Calendar::default() };
        assert_eq!(m.next(noon, 13 * 3600), XMAS + 5 * DAY_S + 12 * 3600);
        for (z, name) in [(0, "UTC"), (7200, "UTC+2"), (-34_200, "UTC-9:30"), (19_800, "UTC+5:30"), (50_400, "UTC+14"), (-1800, "UTC-0:30")] { assert_eq!(zone_name(z), name); }
    }
}
