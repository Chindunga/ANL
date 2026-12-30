//! Settings > Region: the language with an example of what it writes, the keyboard, the computer's name, what sets the
//! clock, the date and the time, and the time zone. The language and the keyboard are the person's; the other two are the system's, which its settings service
//! keeps (`Provider::config`), and an administrator's to change.
use crate::canvas::{mix, Canvas, Color};
use crate::desktop::Rect;
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use intl::{layout::{Chosen, Layout}, msg, zones, Msg};

/// The page's number among those of Settings.
pub const PAGE: usize = 7;
/// The longest name a computer can have, and the longest part of a zone's name that is searched for.
pub const NAME_MAX: usize = 32;
const QUERY_MAX: usize = 32;

/// A date and a time that are being chosen, part by part: year, month, day, hour, minute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct When {
    pub parts: [u32; 5],
    /// The part the keyboard is at, and how many digits of it were typed.
    pub at: usize,
    typed: usize,
}
/// What the parts can be. The system takes no other years (`kernel/src/timeport.rs`).
const PARTS: [(u32, u32); 5] = [(2026, 2099), (1, 12), (1, 31), (0, 23), (0, 59)];

impl When {
    /// `now` is in seconds since 1970; `zone` how far the clock on the wall is from that, in minutes.
    pub fn new(now: i64, zone: i32) -> When {
        let c = zones::civil(now, zone);
        When { parts: [(c.year.max(0) as u32).clamp(PARTS[0].0, PARTS[0].1), c.month, c.day, c.hour, c.minute], at: 0, typed: 0 }
    }
    /// The most this part can be: a month has its own last day.
    fn most(&self, part: usize) -> u32 {
        let [y, m, ..] = self.parts;
        if part != 2 { return PARTS[part].1; }
        match m { 4 | 6 | 9 | 11 => 30, 2 => if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) { 29 } else { 28 }, _ => 31 }
    }
    /// Nothing is half typed any more, and it is a day that there is.
    pub fn settle(&mut self) {
        self.typed = 0;
        for i in 0..5 { self.parts[i] = self.parts[i].clamp(PARTS[i].0, self.most(i)); }
    }
    pub fn go(&mut self, to: usize) { self.settle(); self.at = to.min(4); }
    /// One more or one less, round the end.
    pub fn step(&mut self, up: bool) {
        self.settle();
        let (least, most, v) = (PARTS[self.at].0, self.most(self.at), &mut self.parts[self.at]);
        *v = if up { if *v >= most { least } else { *v + 1 } } else if *v <= least { most } else { *v - 1 };
        self.settle();
    }
    /// A digit, or what stands between two parts; false for anything else.
    pub fn key(&mut self, c: char) -> bool {
        let Some(d) = c.to_digit(10) else {
            // Behind a part that is complete it is there already.
            if matches!(c, '-' | '/' | '.' | ' ' | ':') { if self.typed > 0 { self.go(self.at + 1); } return true; }
            return false;
        };
        let (wide, v) = (if self.at == 0 { 4 } else { 2 }, &mut self.parts[self.at]);
        *v = if self.typed == 0 { d } else { *v * 10 + d };
        self.typed += 1;
        // No other digit fits, so this part is complete.
        if self.typed == wide || self.at > 0 && *v * 10 > PARTS[self.at].1 { self.go(self.at + 1); }
        true
    }
    /// As the system takes it: `2026-12-25 17:30`.
    pub fn text(&self) -> String { let [y, m, d, h, min] = self.parts; format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}") }
    fn part(&self, i: usize) -> String {
        let v = self.parts[i];
        if i == self.at && self.typed > 0 { format!("{v}") } else if i == 0 { format!("{v:04}") } else { format!("{v:02}") }
    }
}

#[derive(Default)]
pub struct RegionState {
    /// As the system has them.
    pub hostname: String,
    pub zone: String,
    /// Whether others on the network may find this computer by its name, and the name they find it by.
    pub shared: bool,
    pub found_as: String,
    /// Whether the network sets the clock and which server is asked; what set it last ("by time.example, 3 min ago"), and what
    /// went wrong when the server was asked.
    pub net_clock: bool,
    pub server: String,
    pub clock_set: String,
    pub clock_trouble: String,
    /// The time, in seconds since 1970, and when that was so for the desktop, in ms; 0 without a system that says.
    pub now: i64,
    pub now_at: u64,
    /// The date and the time as they are being chosen.
    pub when: Option<When>,
    /// The computer's name as it is being typed.
    pub name: Option<String>,
    pub query: String,
    /// The person's keyboard layouts, whether the list has all layouts instead of the zones, and the key that goes to the next.
    pub keys: Chosen,
    pub boards: bool,
    pub turn: String,
    /// The zones with `query` in their names, and how far each is from UTC now, in minutes; or the layouts, and their numbers.
    pub shown: Vec<(String, i32)>,
    /// The one of `shown` the keyboard is at, and the first one that is on the page.
    pub at: usize,
    pub top: usize,
    /// What the settings service was asked for: until when it is waited for, and when it is looked for next.
    pub asked: Option<(&'static str, String, u64, u64)>,
    /// The network was told a name or none: until when it is looked for, and when it is next.
    pub net: Option<(u64, u64)>,
    pub msg: String,
    pub ok: bool,
}

impl RegionState {
    /// Finds the zones, or the layouts, again. The one in use is where the keyboard starts, or the first.
    pub fn find(&mut self) {
        self.top = 0;
        if self.boards {
            let want = self.query.trim().to_lowercase();
            // The person's own first.
            let own = |l: &Layout| self.keys.list().iter().position(|k| k == l).unwrap_or(Chosen::MOST);
            let mut all: Vec<Layout> = Layout::all().collect();
            all.sort_by_key(own);
            self.shown = all.into_iter().filter(|l| l.name().starts_with(&want) || [l.label(), l.english()].iter().any(|n| n.to_lowercase().contains(&want)))
                .map(|l| (String::from(l.label()), l.id() as i32)).collect();
            self.at = 0;
            return;
        }
        let want = self.query.trim().to_lowercase().replace(' ', "_");
        let mut all: Vec<&str> = zones::names().filter(|n| n.to_lowercase().contains(&want)).collect();
        // A distance from UTC is a zone as well, one that is in no list: the one typed, and the one in use.
        let (typed, here) = (want.to_uppercase(), self.zone.clone());
        for z in [&typed, &here] {
            if !z.contains('/') && z.to_lowercase().contains(&want) && zones::find(z).is_some() && !all.contains(&z.as_str()) { all.insert(0, z); }
        }
        self.shown = all.into_iter().filter_map(|n| zones::find(n).map(|z| (String::from(n), z.offset(self.now)))).collect();
        self.at = self.shown.iter().position(|z| z.0 == self.zone).unwrap_or(0);
    }

    /// Whether line `i` of the list is in use, and what stands at its end.
    pub fn line(&self, i: usize) -> (bool, String) {
        let Some((name, n)) = self.shown.get(i) else { return (false, String::new()) };
        if !self.boards { return (*name == self.zone, intl::tz_text(*n)); }
        let l = Layout::from_id(*n as u8);
        (self.keys.has(l), String::from(l.sign()))
    }
    /// What the list has nothing of.
    pub fn nothing(&self) -> &'static str { if self.boards { tr("No keyboard has that in its name.") } else { tr("No time zone has that in its name.") } }
    /// The layouts in use, as the page shows them.
    pub fn keyboards(&self) -> String { self.keys.list().iter().map(|l| l.sign()).collect::<Vec<_>>().join("  ") }
    /// What the list of layouts is about.
    pub fn about_keyboards(&self) -> String { if self.turn.is_empty() { String::from(tr("Choose up to four.")) } else { tf("Choose up to four; {} goes to the next.", &[&self.turn]) } }

    /// One more letter to search for; false if there is no room.
    pub fn search(&mut self, c: char) -> bool {
        let room = !c.is_control() && self.query.chars().count() < QUERY_MAX;
        if room { self.query.push(c); self.find(); }
        room
    }

    /// One more letter of the computer's name; false for one that no name has.
    pub fn letter(&mut self, c: char) -> bool {
        let name = self.name.get_or_insert_with(|| self.hostname.clone());
        let fits = name.len() < NAME_MAX && (c.is_ascii_alphanumeric() || c == '-');
        if fits { name.push(c); }
        fits
    }

    /// The date and the time shown: what is being chosen, or what the clock says.
    pub fn shown_time(&self) -> When { self.when.clone().unwrap_or_else(|| When::new(self.now, zones::find(&self.zone).map_or(0, |z| z.offset(self.now)))) }
    /// Whether a person may set the clock: not while the network does.
    pub fn can_set(&self, admin: bool) -> bool { admin && !self.net_clock && self.now > 0 }

    /// The name that was typed, if the computer has another one.
    pub fn new_name(&self) -> Option<&str> { self.name.as_deref().filter(|n| !n.is_empty() && *n != self.hostname) }

    /// What others on the network see of this computer.
    pub fn about_name(&self) -> String {
        if !self.shared { String::from(tr("Nobody on the network is told the name.")) }
        else if self.found_as.is_empty() { String::from(tr("Others find it once the network is up and the name is free.")) }
        else { tf("Others find it as {}.", &[&self.found_as]) }
    }

    /// What sets the clock.
    pub fn about_clock(&self) -> String {
        if self.net_clock && !self.clock_trouble.is_empty() { format!("{}: {}.", self.server, told(&self.clock_trouble)) }
        else if !self.clock_set.is_empty() { tf("Set {}.", &[&self.clock_set]) }
        else if self.net_clock { tf("{} is asked for the time.", &[&self.server]) }
        else { String::from(tr("The computer's own clock is not checked.")) }
    }

    /// The zone in use for a person: how far it is from UTC, and when that changes.
    pub fn about_zone(&self) -> String {
        let Some(z) = zones::find(&self.zone) else { return String::new() };
        let (m, next) = z.at(self.now);
        match next {
            Some(t) => {
                // The day by the clock before the change.
                let c = zones::civil(t, m);
                tf("{} now, {} from {}", &[&intl::tz_text(m), &intl::tz_text(z.offset(t)), &locale().date(c.year, c.month, c.day)])
            }
            None => tf("{} all year", &[&intl::tz_text(m)]),
        }
    }

    /// How the language writes a date, a time and a number.
    pub fn example(&self) -> String {
        let l = locale();
        let c = zones::civil(self.now, zones::find(&self.zone).map_or(0, |z| z.offset(self.now)));
        format!("{}  \u{b7}  {}  \u{b7}  {}", l.date(c.year, c.month, c.day), l.time(c.hour, c.minute), l.fixed(12_345_678, 2))
    }
}

const TOP: f32 = TITLE_H + 44.0;
const ROW_H: f32 = 30.0;
/// The left half has the language and the rest, the right one the zones.
fn half(w: f32) -> f32 { (w - 44.0) * 0.5 }
fn right(w: f32) -> f32 { 28.0 + half(w) }

pub fn language_rect(w: f32) -> Rect { Rect::new(16.0, TOP, half(w), 84.0) }
pub fn keyboard_rect(w: f32) -> Rect { Rect::new(16.0, TOP + 94.0, half(w), 46.0) }
pub fn name_rect(w: f32) -> Rect { Rect::new(16.0, TOP + 178.0, half(w) - 96.0, 38.0) }
pub fn rename_rect(w: f32) -> Rect { Rect::new(16.0 + half(w) - 88.0, TOP + 178.0, 88.0, 38.0) }
pub fn share_rect(w: f32) -> Rect { Rect::new(16.0, TOP + 258.0, half(w), 62.0) }
pub fn clock_rect(w: f32) -> Rect { Rect::new(16.0, TOP + 330.0, half(w), 62.0) }
pub fn when_rect(w: f32) -> Rect { Rect::new(16.0, TOP + 400.0, half(w) - 96.0, 36.0) }
pub fn set_rect(w: f32) -> Rect { Rect::new(16.0 + half(w) - 88.0, TOP + 400.0, 88.0, 36.0) }
/// Where a part of the date and the time is.
pub fn part_rect(w: f32, i: usize) -> Rect {
    let r = when_rect(w);
    let x = if i == 0 { 0.0 } else { 44.0 + (i - 1) as f32 * 34.0 + if i > 2 { 10.0 } else { 0.0 } };
    Rect::new(r.x + 10.0 + x, r.y + 6.0, if i == 0 { 38.0 } else { 26.0 }, r.h - 12.0)
}
pub fn zone_rect(w: f32) -> Rect { Rect::new(right(w), TOP, half(w), 60.0) }
pub fn search_rect(w: f32) -> Rect { Rect::new(right(w), TOP + 70.0, half(w), 30.0) }
pub fn row_rect(w: f32, slot: usize) -> Rect { Rect::new(right(w), TOP + 108.0 + slot as f32 * ROW_H, half(w), ROW_H - 2.0) }
pub fn capacity(h: f32) -> usize { ((h - TOP - 108.0 - 32.0) / ROW_H).max(1.0) as usize }

/// As much of `t` as is `w` wide; the end of it for what is being typed.
fn fit(f: &mut Fonts, face: Face, size: f32, t: &str, w: f32, end: bool) -> String {
    if !end { return f.fit(face, size, t, w, "\u{2026}"); }
    let mut t = String::from(t);
    while !t.is_empty() && f.measure(face, size, &t, 0.0) > w { t.remove(0); }
    t
}

/// A field with what was typed in it, or a word on what it is for.
pub(crate) fn field(cv: &mut Canvas, f: &mut Fonts, r: Rect, text: &str, hint: &str, typing: bool, acc: Color, pal: &Pal) {
    cv.card(r.x, r.y, r.w, r.h, 12.0, pal);
    cv.stroke_rrect(r.x, r.y, r.w, r.h, 12.0, 1.0, if typing { acc } else { pal.ink3 }, if typing { 0.8 } else { 0.25 });
    let y = r.y + r.h * 0.5 + 4.5;
    if text.is_empty() && !hint.is_empty() {
        let hint = f.fit(Face::Regular, T_BODY, hint, r.w - 24.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_BODY, r.x + 14.0, y, &hint, pal.ink3, 1.0, 0.0);
        return;
    }
    let t = fit(f, Face::Regular, T_BODY, text, r.w - 30.0, true);
    f.draw(cv, Face::Regular, T_BODY, r.x + 14.0, y, &t, pal.ink, 1.0, 0.0);
    if typing { cv.fill_rect(f.caret_after(cv, Face::Regular, T_BODY, r.x + 14.0, &t) as i32, (r.y + r.h * 0.5 - 8.0) as i32, 1, 16, acc, 1.0); }
}

pub fn draw(cv: &mut Canvas, f: &mut Fonts, s: &RegionState, admin: bool, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let l = locale();
    let one = s.keys.list().len() == 1;
    let keys = if one { String::from(s.keys.now().label()) } else { s.keyboards() };
    for (r, name, value) in [(language_rect(w), Msg::LanguageFormats, l.name), (keyboard_rect(w), Msg::KeyboardLayout, keys.as_str())] {
        cv.card(r.x, r.y, r.w, r.h, 14.0, pal);
        if s.boards && name == Msg::KeyboardLayout { cv.stroke_rrect(r.x, r.y, r.w, r.h, 14.0, 1.0, acc, 0.8); }
        let wide = f.draw_right(cv, Face::Semibold, T_BODY, r.x + r.w - 40.0, r.y + 28.0, value, pal.ink2, 1.0);
        let name = f.fit(Face::Regular, T_BODY, msg(&l, name), r.w - 66.0 - wide, "\u{2026}");
        f.draw(cv, Face::Regular, T_BODY, r.x + 16.0, r.y + 28.0, &name, pal.ink, 1.0, 0.0);
        f.draw_right(cv, Face::Regular, T_BODY, r.x + r.w - 16.0, r.y + 28.0, "\u{2192}", pal.ink3, 1.0);
    }
    let r = language_rect(w);
    if s.now > 0 { f.draw(cv, Face::Regular, T_SMALL, r.x + 16.0, r.y + 60.0, &s.example(), pal.ink2, 1.0, 0.0); }

    let r = name_rect(w);
    f.draw(cv, Face::Semibold, T_SECTION, 24.0, r.y - 12.0, msg(&l, Msg::ComputerName), pal.ink, 1.0, 0.0);
    field(cv, f, r, s.name.as_deref().unwrap_or(&s.hostname), "", s.name.is_some(), acc, pal);
    let b = rename_rect(w);
    let on = admin && s.new_name().is_some();
    let ink = cv.choice(b.x, b.y, b.w, b.h, 12.0, on, acc, 0.30, pal.ink3, pal);
    f.draw_in(cv, Face::Semibold, T_BODY, (b.x, b.w), b.y + 23.5, tr("Rename"), ink, 1.0);
    let note = if admin { tr("Letters, digits and dashes. The Terminal shows it.") } else { tr("An administrator can change the name, the clock and the time zone.") };
    let mut y = r.y + r.h + 20.0;
    for t in f.wrap(Face::Regular, T_SMALL, note, half(w) - 16.0) { f.draw(cv, Face::Regular, T_SMALL, 24.0, y, &t, pal.ink3, 1.0, 0.0); y += 16.0; }

    for (r, name, about, on) in [(share_rect(w), Msg::OnTheNetwork, s.about_name(), s.shared), (clock_rect(w), Msg::NetworkClock, s.about_clock(), s.net_clock)] {
        cv.card(r.x, r.y, r.w, r.h, 14.0, pal);
        let name = fit(f, Face::Regular, T_BODY, msg(&l, name), r.w - 90.0, false);
        f.draw(cv, Face::Regular, T_BODY, r.x + 16.0, r.y + 26.0, &name, pal.ink, 1.0, 0.0);
        let about = fit(f, Face::Regular, T_SMALL, &about, r.w - 32.0, false);
        f.draw(cv, Face::Regular, T_SMALL, r.x + 16.0, r.y + 48.0, &about, pal.ink2, 1.0, 0.0);
        crate::sysui::toggle(cv, Rect::new(r.x + r.w - 62.0, r.y + 9.0, 46.0, 24.0), on, !admin, acc, pal);
    }

    let r = when_rect(w);
    let (can, when) = (s.can_set(admin), s.shown_time());
    if s.now > 0 {
        cv.card(r.x, r.y, r.w, r.h, 12.0, pal);
        cv.stroke_rrect(r.x, r.y, r.w, r.h, 12.0, 1.0, if s.when.is_some() { acc } else { pal.ink3 }, if s.when.is_some() { 0.8 } else { 0.25 });
        // Year, month, day, hour and minute go from the left in every language.
        let size = f.alike(Face::Regular, T_BODY, [(when.part(0).as_str(), part_rect(w, 0).w + 8.0)]);
        cv.upright(r.x, r.w, |cv, left| for i in 0..5 {
            let mut c = part_rect(w, i);
            c.x += left - r.x;
            let on = s.when.is_some() && i == when.at;
            if on { cv.fill_rrect(c.x, c.y, c.w, c.h, 6.0, mix(acc, pal.card, 0.70), 1.0); }
            let ink = if can { pal.ink } else { pal.ink3 };
            f.draw_centered(cv, Face::Regular, size, c.x + c.w * 0.5, r.y + 22.5, &when.part(i), ink, 1.0);
            if let Some(t) = ["-", "-", "", ":"].get(i) { f.draw_centered(cv, Face::Regular, size, c.x + c.w + 4.0, r.y + 22.0, t, pal.ink3, 1.0); }
        });
        let b = set_rect(w);
        let on = can && s.when.is_some();
        let ink = cv.choice(b.x, b.y, b.w, b.h, 12.0, on, acc, 0.30, pal.ink3, pal);
        f.draw_in(cv, Face::Semibold, T_BODY, (b.x, b.w), b.y + 22.5, tr("Set"), ink, 1.0);
    }

    let r = zone_rect(w);
    cv.card(r.x, r.y, r.w, r.h, 14.0, pal);
    let head = msg(&l, if s.boards { Msg::KeyboardLayout } else { Msg::TimeZone });
    f.draw(cv, Face::Regular, T_BODY, r.x + 16.0, r.y + 26.0, head, pal.ink, 1.0, 0.0);
    let label = f.measure(Face::Regular, T_BODY, head, 0.0);
    let name = fit(f, Face::Semibold, T_BODY, if s.boards { &keys } else { &s.zone }, r.w - 48.0 - label, false);
    f.draw_right(cv, Face::Semibold, T_BODY, r.x + r.w - 16.0, r.y + 26.0, &name, pal.ink2, 1.0);
    let about = f.fit(Face::Regular, T_SMALL, &if s.boards { s.about_keyboards() } else { s.about_zone() }, r.w - 28.0, "\u{2026}");
    f.draw(cv, Face::Regular, T_SMALL, r.x + 16.0, r.y + 46.0, &about, pal.ink3, 1.0, 0.0);
    field(cv, f, search_rect(w), &s.query, if s.boards { tr("Search for a keyboard") } else { tr("Search for a city, or UTC+2") }, !s.query.is_empty(), acc, pal);
    if s.shown.is_empty() { f.draw(cv, Face::Regular, T_BODY, right(w) + 14.0, row_rect(w, 0).y + 19.0, s.nothing(), pal.ink3, 1.0, 0.0); }
    for (slot, (i, (name, _))) in s.shown.iter().enumerate().skip(s.top).take(capacity(h)).enumerate() {
        let r = row_rect(w, slot);
        let (used, end) = s.line(i);
        cv.row(r.x, r.y, r.w, r.h, 9.0, i == s.at, acc, pal);
        if used { cv.fill_circle(r.x + 13.0, r.y + r.h * 0.5, 3.5, if i == s.at { pal.ink } else { acc }, 1.0); }
        let t = fit(f, Face::Regular, T_BODY, &name.replace('_', " "), r.w - 120.0, false);
        f.draw(cv, if used { Face::Semibold } else { Face::Regular }, T_BODY, r.x + 24.0, r.y + 18.5, &t, pal.ink, 1.0, 0.0);
        f.draw_right(cv, Face::Regular, T_SMALL, r.x + r.w - 14.0, r.y + 18.5, &end, pal.ink2, 1.0);
    }
    if !s.msg.is_empty() { f.draw(cv, Face::Regular, T_SMALL, 24.0, h - 14.0, &told(&s.msg), if s.ok { pal.ink2 } else { pal.bad }, 1.0, 0.0); }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(w: &When, t: &str) -> String { let mut w = w.clone(); for c in t.chars() { assert!(w.key(c), "{c}"); } w.settle(); w.text() }

    #[test]
    fn a_date_and_a_time_are_chosen() {
        let w = When::new(1_798_219_200, 60);
        assert_eq!(w.text(), "2026-12-25 18:20");
        // All of it, with and without what stands between the parts, and parts of one digit.
        for t in ["2028-02-29 23:59", "202802292359", "2028/2/29 23.59", "2028 2 29 23 59"] { assert_eq!(typed(&w, t), "2028-02-29 23:59", "{t}"); }
        assert_eq!(typed(&w, "2027-6-5 7:8"), "2027-06-05 07:08");
        // Only some of it, and what is no date.
        assert_eq!(typed(&w, "2031"), "2031-12-25 18:20");
        assert_eq!(typed(&w, "2027-02-31 24:5"), "2027-02-28 23:05");
        assert_eq!(typed(&w, "1999-00-00 00:00"), "2026-01-01 00:00");
        assert_eq!(typed(&w, "9999"), "2099-12-25 18:20");
        assert!(!w.clone().key('x'));
    }
    #[test]
    fn steps_go_round() {
        let mut w = When::new(1_798_219_200, 60);
        w.go(1); w.step(true); assert_eq!(w.text(), "2026-01-25 18:20");
        w.step(false); w.step(false); assert_eq!(w.text(), "2026-11-25 18:20");
        w.go(2); for _ in 0..6 { w.step(true); } assert_eq!(w.text(), "2026-11-01 18:20");
        w.step(false); assert_eq!(w.text(), "2026-11-30 18:20");
        // A shorter month has another last day.
        w.go(1); for _ in 0..3 { w.step(true); } assert_eq!(w.text(), "2026-02-28 18:20");
        w.go(9); w.step(false); assert_eq!((w.at, w.text().as_str()), (4, "2026-02-28 18:19"));
        w.go(0); w.step(false); assert_eq!(w.text(), "2099-02-28 18:19");
    }
}
