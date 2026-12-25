//! Dates and times of day (SDK 1.6). The system counts seconds since 1970 in UTC; `aurora_sdk::time` adds the machine's
//! time zone.
use alloc::format;
use alloc::string::String;

/// A moment as calendars and clocks show it (the Gregorian calendar).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DateTime {
    pub year: i32,
    /// 1 to 12.
    pub month: u8,
    /// 1 to 31.
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

const DAY: i64 = 86_400;

/// Days from 1970-01-01 to a date. In years that begin in March a leap day is the last day.
fn day_number(year: i32, month: u8, day: u8) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let doy = (153 * (i64::from(month) + if month > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + doy - 719_468
}

/// How many days a month has.
pub fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl DateTime {
    /// The moment `unix` seconds after 1970 began, where clocks are `zone` minutes ahead of UTC.
    pub fn new(unix: i64, zone: i64) -> DateTime {
        // Year 1 to year 9999.
        let s = unix.saturating_add(zone.saturating_mul(60)).clamp(-62_135_596_800, 253_402_300_799);
        let (d, t) = (s.div_euclid(DAY), s.rem_euclid(DAY));
        let z = d + 719_468;
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + z.div_euclid(146_097) * 400 + i64::from(month <= 2);
        DateTime { year: year as i32, month: month as u8, day: (doy - (153 * mp + 2) / 5 + 1) as u8, hour: (t / 3600) as u8, minute: (t / 60 % 60) as u8, second: (t % 60) as u8 }
    }
    /// Seconds since 1970 in UTC, where clocks are `zone` minutes ahead of it. `None` for a date or time there is not.
    pub fn unix(&self, zone: i64) -> Option<i64> {
        if !(1..=12).contains(&self.month) || !(1..=days_in_month(self.year, self.month)).contains(&self.day) || self.hour > 23 || self.minute > 59 || self.second > 59 { return None; }
        let s = i64::from(self.hour) * 3600 + i64::from(self.minute) * 60 + i64::from(self.second);
        Some(day_number(self.year, self.month, self.day) * DAY + s - zone * 60)
    }
    /// 0 is Monday, 6 is Sunday.
    pub fn weekday(&self) -> u8 { (day_number(self.year, self.month, self.day) + 3).rem_euclid(7) as u8 }
    /// `2026-12-25`.
    pub fn date(&self) -> String { format!("{:04}-{:02}-{:02}", self.year, self.month, self.day) }
    /// `14:05`.
    pub fn time(&self) -> String { format!("{:02}:{:02}", self.hour, self.minute) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_moments() {
        let t = DateTime::new(1_798_200_300, 0);
        assert_eq!((t.date().as_str(), t.time().as_str(), t.second, t.weekday()), ("2026-12-25", "12:05", 0, 4));
        assert_eq!(DateTime::new(1_798_200_300, 13 * 60).date(), "2026-12-26");
        assert_eq!(DateTime::new(1_798_200_300, -13 * 60).time(), "23:05");
        assert_eq!(DateTime::new(0, 0), DateTime { year: 1970, month: 1, day: 1, hour: 0, minute: 0, second: 0 });
        assert_eq!(DateTime::new(-1, 0).date(), "1969-12-31");
        assert_eq!(DateTime::new(951_782_400, 0).date(), "2000-02-29");
        assert_eq!(DateTime::new(i64::MAX, i64::MAX).date(), "9999-12-31");
        assert_eq!(DateTime::new(i64::MIN, i64::MIN).date(), "0001-01-01");
    }

    #[test]
    fn there_and_back() {
        let mut was = DateTime::new(-62_135_596_800, 0);
        for i in 1..40_000i64 {
            let s = -62_135_596_800 + i * 7_888_123;
            let t = DateTime::new(s, 90);
            assert_eq!(t.unix(90), Some(s), "{t:?}");
            assert!(t > was && t.month >= 1 && t.day <= days_in_month(t.year, t.month));
            was = t;
        }
        let d = DateTime { year: 2027, month: 2, day: 28, hour: 23, minute: 59, second: 59 };
        assert_eq!(DateTime::new(d.unix(0).unwrap() + 1, 0).date(), "2027-03-01");
        for bad in [DateTime { day: 29, ..d }, DateTime { month: 0, ..d }, DateTime { month: 13, ..d }, DateTime { day: 0, ..d }, DateTime { hour: 24, ..d }, DateTime { minute: 60, ..d }] {
            assert_eq!(bad.unix(0), None);
        }
    }
}
