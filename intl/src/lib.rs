//! Locales, formatting, message catalogs and keyboard layouts for AuroraOS (`no_std` + `alloc`).
//!
//! - [`Locale`]: how numbers, dates and times are written, which way text runs, the native name.
//! - [`msg`] and [`msg_count`]: the desktop's translatable strings, with English as the fallback for any
//!   message a catalog lacks, and plural rules per language.
//! - [`layout`]: keyboard layouts (scancode to character, with AltGr) and dead-key composition.
#![no_std]
extern crate alloc;

pub mod catalog;
pub mod menus;
pub mod mended;
pub mod news;
pub mod system;
pub mod stopped;
pub mod words;
pub mod layout;
mod keytables;
pub mod zones;

use alloc::format;
use alloc::string::String;

pub use catalog::{msg, msg_count, position, Counted, Msg};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateOrder { Mdy, Dmy, Ymd }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Locale {
    /// BCP 47 tag, e.g. `de-DE`.
    pub tag: &'static str,
    /// The language's own name for itself.
    pub name: &'static str,
    pub decimal: &'static str,
    pub group: &'static str,
    pub date: DateOrder,
    pub date_sep: &'static str,
    pub h24: bool,
    pub am: &'static str,
    pub pm: &'static str,
    /// Right-to-left script.
    pub rtl: bool,
    /// Native digits: the character for 0 (the rest follow it), or None for ASCII digits.
    pub zero: Option<char>,
    pub months: [&'static str; 12],
    pub weekdays: [&'static str; 7],
}

const EN_MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const EN_DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

pub const LOCALES: [Locale; 6] = [
    Locale { tag: "en-US", name: "English (US)", decimal: ".", group: ",", date: DateOrder::Mdy, date_sep: "/", h24: false, am: "AM", pm: "PM",
             rtl: false, zero: None, months: EN_MONTHS, weekdays: EN_DAYS },
    Locale { tag: "en-GB", name: "English (UK)", decimal: ".", group: ",", date: DateOrder::Dmy, date_sep: "/", h24: true, am: "am", pm: "pm",
             rtl: false, zero: None, months: EN_MONTHS, weekdays: EN_DAYS },
    Locale { tag: "de-DE", name: "Deutsch", decimal: ",", group: ".", date: DateOrder::Dmy, date_sep: ".", h24: true, am: "AM", pm: "PM",
             rtl: false, zero: None,
             months: ["Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.", "Nov.", "Dez."],
             weekdays: ["Mo.", "Di.", "Mi.", "Do.", "Fr.", "Sa.", "So."] },
    Locale { tag: "fr-FR", name: "Français", decimal: ",", group: "\u{202F}", date: DateOrder::Dmy, date_sep: "/", h24: true, am: "AM", pm: "PM",
             rtl: false, zero: None,
             months: ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."],
             weekdays: ["lun.", "mar.", "mer.", "jeu.", "ven.", "sam.", "dim."] },
    Locale { tag: "ar-EG", name: "العربية", decimal: "\u{066B}", group: "\u{066C}", date: DateOrder::Dmy, date_sep: "/", h24: false, am: "ص", pm: "م",
             rtl: true, zero: Some('\u{0660}'),
             months: ["يناير", "فبراير", "مارس", "أبريل", "مايو", "يونيو", "يوليو", "أغسطس", "سبتمبر", "أكتوبر", "نوفمبر", "ديسمبر"],
             weekdays: ["الاثنين", "الثلاثاء", "الأربعاء", "الخميس", "الجمعة", "السبت", "الأحد"] },
    Locale { tag: "he-IL", name: "עברית", decimal: ".", group: ",", date: DateOrder::Dmy, date_sep: ".", h24: true, am: "AM", pm: "PM",
             rtl: true, zero: None,
             months: ["ינו׳", "פבר׳", "מרץ", "אפר׳", "מאי", "יוני", "יולי", "אוג׳", "ספט׳", "אוק׳", "נוב׳", "דצמ׳"],
             weekdays: ["יום ב׳", "יום ג׳", "יום ד׳", "יום ה׳", "יום ו׳", "שבת", "יום א׳"] },
];

pub const DEFAULT: Locale = LOCALES[0];

/// The locale for a tag (case does not matter; `de` finds `de-DE`).
pub fn find(tag: &str) -> Option<Locale> {
    LOCALES.iter().find(|l| l.tag.eq_ignore_ascii_case(tag)).or_else(|| {
        LOCALES.iter().find(|l| l.tag.split('-').next().is_some_and(|lang| lang.eq_ignore_ascii_case(tag)))
    }).copied()
}

/// How [`tz_minutes`] reads it, for a distance of `minutes` from UTC: `UTC`, `UTC+2`, `UTC-9:30`.
pub fn tz_text(minutes: i32) -> alloc::string::String {
    let m = minutes.unsigned_abs();
    let sign = if minutes < 0 { '-' } else { '+' };
    match (m / 60, m % 60) {
        (0, 0) => alloc::string::String::from("UTC"),
        (h, 0) => alloc::format!("UTC{sign}{h}"),
        (h, m) => alloc::format!("UTC{sign}{h}:{m:02}"),
    }
}

/// Minutes east of UTC for a time zone written `UTC`, `UTC+H`, `UTC-H` or `UTC+H:MM` (from -12:00 to +14:00), the
/// form configd stores (`timezone`).
pub fn tz_minutes(v: &str) -> Option<i32> {
    let r = v.strip_prefix("UTC")?;
    if r.is_empty() { return Some(0); }
    let (sign, r) = match r.as_bytes()[0] { b'+' => (1, &r[1..]), b'-' => (-1, &r[1..]), _ => return None };
    let (h, m) = r.split_once(':').unwrap_or((r, "0"));
    if h.is_empty() || h.len() > 2 || m.is_empty() || m.len() > 2 || !h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit()) { return None; }
    let (h, m) = (h.parse::<i32>().ok()?, m.parse::<i32>().ok()?);
    let t = sign * (h * 60 + m);
    (m < 60 && (-720..=840).contains(&t)).then_some(t)
}

impl Locale {
    /// Index into [`LOCALES`].
    pub fn index(&self) -> usize { LOCALES.iter().position(|l| l.tag == self.tag).unwrap_or(0) }

    fn digits(&self, s: &str) -> String {
        match self.zero {
            None => String::from(s),
            Some(z) => s.chars().map(|c| if c.is_ascii_digit() { char::from_u32(z as u32 + (c as u32 - '0' as u32)).unwrap_or(c) } else { c }).collect(),
        }
    }

    /// An integer with digit grouping: 1,234,567 / 1.234.567 / 1 234 567.
    pub fn int(&self, n: i64) -> String {
        let neg = n < 0;
        let raw = format!("{}", n.unsigned_abs());
        let mut out = String::new();
        for (i, c) in raw.chars().enumerate() {
            if i > 0 && (raw.len() - i) % 3 == 0 { out.push_str(self.group); }
            out.push(c);
        }
        let s = self.digits(&out);
        if neg { format!("-{}", s) } else { s }
    }

    /// A fixed-point number: `value / 10^places` with `places` decimals.
    /// Precision is capped at 19, the maximum decimal width of an i64 magnitude.
    pub fn fixed(&self, value: i64, places: u32) -> String {
        let places = places.min(19);
        if places == 0 { return self.int(value); }
        let p = 10u64.pow(places);
        let magnitude = value.unsigned_abs();
        // At least one decimal place ensures the whole part fits in i64.
        let whole = self.int((magnitude / p) as i64);
        let frac = self.digits(&format!("{:0w$}", magnitude % p, w = places as usize));
        format!("{}{}{}{}", if value < 0 { "-" } else { "" }, whole, self.decimal, frac)
    }

    /// A date (year, month 1..12, day).
    pub fn date(&self, y: i32, m: u32, d: u32) -> String {
        let s = match self.date {
            DateOrder::Mdy => format!("{:02}{s}{:02}{s}{}", m, d, y, s = self.date_sep),
            DateOrder::Dmy => format!("{:02}{s}{:02}{s}{}", d, m, y, s = self.date_sep),
            DateOrder::Ymd => format!("{}{s}{:02}{s}{:02}", y, m, d, s = self.date_sep),
        };
        self.digits(&s)
    }

    /// A time of day (24-hour or 12-hour as the locale writes it).
    pub fn time(&self, h: u32, min: u32) -> String {
        if self.h24 { return self.digits(&format!("{:02}:{:02}", h, min)); }
        let h12 = if h % 12 == 0 { 12 } else { h % 12 };
        self.digits(&format!("{}:{:02} {}", h12, min, if h < 12 { self.am } else { self.pm }))
    }

    /// A day of this year.
    pub fn day(&self, day: u32, month: u32) -> String {
        let (d, mo) = (self.digits(&format!("{}", day)), self.months[(month.clamp(1, 12) - 1) as usize]);
        match self.tag { "en-US" => format!("{} {}", mo, d), "de-DE" => format!("{}. {}", d, mo), _ => format!("{} {}", d, mo) }
    }

    /// The top bar's clock: weekday, day, month and time. `weekday` is 0 for Monday.
    pub fn bar_clock(&self, weekday: u32, day: u32, month: u32, h: u32, min: u32) -> String {
        let wd = self.weekdays[(weekday % 7) as usize];
        format!("{} {}  {}", wd, self.day(day, month), self.time(h, min))
    }
}

/// CLDR plural categories.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plural { Zero, One, Two, Few, Many, Other }

/// The plural category of `n` in the locale's language (CLDR rules for integers).
pub fn plural(l: &Locale, n: u64) -> Plural {
    match l.tag.split('-').next().unwrap_or("en") {
        "fr" => if n <= 1 { Plural::One } else { Plural::Other },
        "ar" => match n { 0 => Plural::Zero, 1 => Plural::One, 2 => Plural::Two, _ => match n % 100 { 3..=10 => Plural::Few, 11..=99 => Plural::Many, _ => Plural::Other } },
        "he" => match n { 1 => Plural::One, 2 => Plural::Two, _ => Plural::Other },
        _ => if n == 1 { Plural::One } else { Plural::Other },
    }
}

#[cfg(test)]
mod tz_tests {
    use super::tz_minutes;
    #[test]
    fn zones() {
        assert_eq!(tz_minutes("UTC"), Some(0));
        assert_eq!(tz_minutes("UTC+2"), Some(120));
        assert_eq!(tz_minutes("UTC-5"), Some(-300));
        assert_eq!(tz_minutes("UTC+5:30"), Some(330));
        assert_eq!(tz_minutes("UTC+14"), Some(840));
        for m in (-12 * 60..=14 * 60).step_by(15) { assert_eq!(tz_minutes(&super::tz_text(m)), Some(m)); }
        assert_eq!((super::tz_text(0).as_str(), super::tz_text(-570).as_str()), ("UTC", "UTC-9:30"));
        for bad in ["", "GMT", "UTC+15", "UTC-13", "UTC+", "UTC+2:60", "UTC+2:", "UTC 2", "UTC+123"] { assert_eq!(tz_minutes(bad), None, "{}", bad); }
    }
}

#[cfg(test)]
mod tests;
