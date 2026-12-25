//! Time zones: how far a place's clocks are ahead of UTC, and when they change to and from summer time.
//!
//! The names and rules are those of the IANA time zone database (`table.rs`, written by `scripts/gen-zones.py`): one
//! rule for each zone, the one that holds from now on. The past is not in it, so an old moment is shown as today's rule
//! would have it. Morocco's clocks change around Ramadan, which no rule says; its zone has the rest of the year's time.

mod table;
pub use table::VERSION;

/// The clock changes on the `week`th `weekday` (0 is Sunday) of `month`, the last one for week 5, `minute` minutes after
/// that day began on the clock before the change. That may be on the day before or some days after.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Change { month: u8, week: u8, weekday: u8, minute: i32 }

/// In minutes ahead of UTC, from `start` to `end` of each year; south of the equator the end comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Summer { offset: i32, start: Change, end: Change }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Zone { standard: i32, summer: Option<Summer> }

/// Days from 1970-01-01 to the first day of a month.
fn month_start(year: i64, month: u8) -> i64 {
    const BEFORE: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let leap = |y: i64| y.rem_euclid(4) == 0 && (y.rem_euclid(100) != 0 || y.rem_euclid(400) == 0);
    let y = year - 1;
    y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) - 719_162 + BEFORE[usize::from(month - 1) % 12] + i64::from(month > 2 && leap(year))
}

impl Change {
    /// When it is in `year`, in seconds since 1970, by a clock `offset` minutes ahead of UTC.
    fn when(&self, year: i64, offset: i32) -> i64 {
        let first = month_start(year, self.month);
        let next = if self.month == 12 { month_start(year + 1, 1) } else { month_start(year, self.month + 1) };
        // 1970-01-01 was a Thursday.
        let mut day = first + (i64::from(self.weekday) - (first + 4)).rem_euclid(7) + 7 * (i64::from(self.week) - 1);
        if day >= next { day -= 7; }
        day * 86_400 + i64::from(self.minute - offset) * 60
    }
}

impl Zone {
    /// Clocks that never change, `offset` minutes ahead of UTC.
    pub const fn fixed(offset: i32) -> Zone { Zone { standard: offset, summer: None } }

    /// Whether its clocks change at all.
    pub fn changes(&self) -> bool { self.summer.is_some() }

    /// Minutes its clocks are ahead of UTC at `unix` seconds since 1970, and when that changes next.
    pub fn at(&self, unix: i64) -> (i32, Option<i64>) {
        let Some(s) = self.summer else { return (self.standard, None) };
        let (mut last, mut next) = ((i64::MIN, self.standard), None::<i64>);
        // No change is within a day of the turn of the year, but the year here may not be the one in UTC.
        let year = 1970 + unix.clamp(-62_000_000_000, 253_000_000_000).div_euclid(31_556_952);
        for y in year - 1..=year + 1 {
            for (t, to) in [(s.start.when(y, self.standard), s.offset), (s.end.when(y, s.offset), self.standard)] {
                if t <= unix { if t > last.0 { last = (t, to); } } else if next.is_none_or(|n| t < n) { next = Some(t); }
            }
        }
        (last.1, next)
    }

    /// Minutes its clocks are ahead of UTC at `unix` seconds since 1970.
    pub fn offset(&self, unix: i64) -> i32 { self.at(unix).0 }

    /// When its clocks show this date and time, in seconds since 1970; None if there is no such day or hour. A time that
    /// they show twice is the first one; one they jump over is as long after the jump as it is after the hour before it.
    pub fn moment(&self, year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Option<i64> {
        if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || day == 0 || hour > 23 || minute > 59 || second > 59 { return None; }
        let (y, m) = (i64::from(year), month as u8);
        let first = month_start(y, m);
        let next = if m == 12 { month_start(y + 1, 1) } else { month_start(y, m + 1) };
        let days = first + i64::from(day) - 1;
        if days >= next { return None; }
        let shown = days * 86_400 + i64::from(hour * 3600 + minute * 60 + second);
        // By the offset before a change that day, unless it is after the change by both.
        let before = shown - i64::from(self.offset(shown - 86_400)) * 60;
        let after = shown - i64::from(self.offset(shown + 86_400)) * 60;
        Some(if [before, after].iter().all(|t| i64::from(self.offset(*t)) * 60 + t != shown) || i64::from(self.offset(before)) * 60 + before == shown { before } else { after })
    }
}

/// A moment on a clock: `month` and `day` count from 1, `weekday` from 0 for Monday.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil { pub year: i32, pub month: u32, pub day: u32, pub weekday: u32, pub hour: u32, pub minute: u32 }

/// What a clock `offset` minutes ahead of UTC shows at `unix` seconds since 1970.
pub fn civil(unix: i64, offset: i32) -> Civil {
    let t = unix.clamp(-62_000_000_000, 253_000_000_000) + i64::from(offset) * 60;
    let (days, second) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    // Not later than the year it is in, and then forward.
    let mut year = 1969 + if days < 0 { days.div_euclid(365) } else { days / 366 };
    while month_start(year + 1, 1) <= days { year += 1; }
    let month = (2..=12).take_while(|&m| month_start(year, m) <= days).last().unwrap_or(1);
    let u = |v: i64| v as u32;
    Civil { year: year as i32, month: u32::from(month), day: u(days - month_start(year, month) + 1), weekday: u((days + 3).rem_euclid(7)), hour: u(second / 3600), minute: u(second / 60 % 60) }
}

/// The zone for a name of the database (`Europe/Berlin`) or a distance from UTC ([`super::tz_minutes`]).
pub fn find(name: &str) -> Option<Zone> {
    if let Some(m) = super::tz_minutes(name) { return Some(Zone::fixed(m)); }
    let i = table::NAMES.binary_search_by(|(n, _)| (*n).cmp(name)).ok()?;
    table::RULES.get(usize::from(table::NAMES[i].1)).copied()
}

/// Every name [`find`] knows, in alphabetical order.
pub fn names() -> impl Iterator<Item = &'static str> { table::NAMES.iter().map(|(n, _)| *n) }

#[cfg(test)]
mod tests {
    use super::*;

    /// Each rule against what Python's `zoneinfo` says, at the seconds around every change of five years.
    #[test]
    fn the_same_as_another_implementation() {
        let mut n = 0;
        let mut before: Option<(&str, i64, i32)> = None;
        for l in include_str!("tests.txt").lines().filter(|l| !l.starts_with('#')) {
            let mut w = l.split(' ');
            let (name, t, want) = (w.next().unwrap(), w.next().unwrap().parse::<i64>().unwrap(), w.next().unwrap().parse::<i32>().unwrap());
            let z = find(name).unwrap();
            assert_eq!(z.offset(t), want, "{l}");
            if let Some((_, was, o)) = before.filter(|b| b.0 == name) {
                // The change before `t` is foretold from the moment before it.
                assert_eq!(z.at(was).1, Some(if o == want { t + 1 } else { t }), "{l}");
            }
            before = Some((name, t, want));
            n += 1;
        }
        assert!(n > 500, "{n}");
    }

    #[test]
    fn moments_on_a_clock() {
        let c = |t, o| { let c = civil(t, o); (c.year, c.month, c.day, c.weekday, c.hour, c.minute) };
        assert_eq!(c(0, 0), (1970, 1, 1, 3, 0, 0));
        assert_eq!(c(0, -60), (1969, 12, 31, 2, 23, 0));
        // Friday, 25 December 2026, 17:20 UTC, and the last minute of a leap February by a clock ahead of UTC.
        assert_eq!(c(1_798_219_200, 60), (2026, 12, 25, 4, 18, 20));
        assert_eq!(c(1_835_481_540, 330), (2028, 3, 1, 2, 5, 29));
        assert_eq!(c(1_835_481_540, 0), (2028, 2, 29, 1, 23, 59));
        // Day by day over all of it there is: each is the day after the one before.
        let mut was = c(-62_000_000_000, 0);
        for d in 1..=3_645_833 {
            let now = c(-62_000_000_000 + d * 86_400, 0);
            assert!(now.3 == (was.3 + 1) % 7 && (now.0, now.1, now.2) > (was.0, was.1, was.2) && (now.2 == was.2 + 1 || now.2 == 1 && was.2 >= 28), "{was:?} {now:?}");
            was = now;
        }
        for t in [i64::MIN, i64::MAX] { let _ = civil(t, 840); }
    }

    #[test]
    fn a_time_on_a_clock_is_a_moment() {
        let b = find("Europe/Berlin").unwrap();
        // There and back, for every hour of two years, in zones on both sides of the equator and one that moves by half an hour.
        for z in ["Europe/Berlin", "America/New_York", "Australia/Lord_Howe", "America/Santiago", "UTC", "Asia/Kolkata"].map(|z| find(z).unwrap()) {
            let mut twice = 0;
            for h in 0..17_520 {
                let t = 1_767_225_600 + h * 3600;
                let c = civil(t, z.offset(t));
                let back = z.moment(c.year, c.month, c.day, c.hour, c.minute, 0).unwrap();
                if back != t { twice += 1; assert!(t - back == 3600 || t - back == 1800, "{c:?}"); }
            }
            assert!(twice <= 2, "{twice}");
        }
        assert_eq!(b.moment(2026, 12, 25, 18, 20, 7), Some(1_798_219_207));
        // The clocks go from 2:00 to 3:00: 2:30 is no time at all, and half an hour after 2:00.
        assert_eq!(b.moment(2026, 3, 29, 2, 30, 0), Some(b.moment(2026, 3, 29, 3, 30, 0).unwrap()));
        // From 3:00 back to 2:00: 2:30 is there twice.
        assert_eq!(b.moment(2026, 10, 25, 2, 30, 0), Some(b.moment(2026, 10, 25, 3, 30, 0).unwrap() - 7200));
        for (y, m, d, h, i, s) in [(2026, 2, 29, 0, 0, 0), (2026, 13, 1, 0, 0, 0), (2026, 0, 1, 0, 0, 0), (2026, 4, 31, 0, 0, 0), (2026, 1, 0, 0, 0, 0), (2026, 1, 1, 24, 0, 0), (2026, 1, 1, 0, 60, 0), (2026, 1, 1, 0, 0, 60), (1969, 1, 1, 0, 0, 0)] {
            assert_eq!(b.moment(y, m, d, h, i, s), None);
        }
        assert!(b.moment(2028, 2, 29, 0, 0, 0).is_some() && b.moment(2027, 12, 31, 23, 59, 59).is_some());
    }

    #[test]
    fn names_are_found() {
        assert!(names().zip(names().skip(1)).all(|(a, b)| a < b));
        for n in names() {
            assert!(find(n).is_some() && n.len() <= 32 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_-+".contains(&b)), "{n}");
        }
        assert_eq!((find("UTC+5:30"), find("UTC")), (Some(Zone::fixed(330)), Some(Zone::fixed(0))));
        for bad in ["", "Europe", "europe/berlin", "Europe/Berlin ", "Mars", "GMT"] { assert_eq!(find(bad), None, "{bad}"); }
        assert_eq!(find("Asia/Kolkata"), Some(Zone::fixed(330)));
        assert!(!find("Asia/Tokyo").unwrap().changes() && find("Europe/Berlin").unwrap().changes());
        // The far past and future.
        for t in [i64::MIN, -1, 0, i64::MAX] { let _ = find("Europe/Berlin").unwrap().at(t); }
        assert_eq!(find("Europe/Berlin").unwrap().offset(0), 60);
    }
}
