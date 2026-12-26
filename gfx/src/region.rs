//! Settings > Region: the language with an example of what it writes, the keyboard, the computer's name, what sets the
//! clock, and the time zone. The language and the keyboard are the person's; the other two are the system's, which its settings service
//! keeps (`Provider::config`), and an administrator's to change.
use crate::canvas::{mix, Canvas, Color};
use crate::desktop::Rect;
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use intl::{msg, zones, Msg};

/// The page's number among those of Settings.
pub const PAGE: usize = 7;
/// The longest name a computer can have, and the longest part of a zone's name that is searched for.
pub const NAME_MAX: usize = 32;
const QUERY_MAX: usize = 32;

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
    /// When they were read, in seconds since 1970; 0 without a system that says.
    pub now: i64,
    /// The computer's name as it is being typed.
    pub name: Option<String>,
    pub query: String,
    /// The zones with `query` in their names, and how far each is from UTC now, in minutes.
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
    /// Finds the zones again. The one in use is where the keyboard starts, or the first.
    pub fn find(&mut self) {
        let want = self.query.trim().to_lowercase().replace(' ', "_");
        let mut all: Vec<&str> = zones::names().filter(|n| n.to_lowercase().contains(&want)).collect();
        // A distance from UTC is a zone as well, one that is in no list: the one typed, and the one in use.
        let (typed, here) = (want.to_uppercase(), self.zone.clone());
        for z in [&typed, &here] {
            if !z.contains('/') && z.to_lowercase().contains(&want) && zones::find(z).is_some() && !all.contains(&z.as_str()) { all.insert(0, z); }
        }
        self.shown = all.into_iter().filter_map(|n| zones::find(n).map(|z| (String::from(n), z.offset(self.now)))).collect();
        self.at = self.shown.iter().position(|z| z.0 == self.zone).unwrap_or(0);
        self.top = 0;
    }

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

    /// The name that was typed, if the computer has another one.
    pub fn new_name(&self) -> Option<&str> { self.name.as_deref().filter(|n| !n.is_empty() && *n != self.hostname) }

    /// What others on the network see of this computer.
    pub fn about_name(&self) -> String {
        if !self.shared { String::from("Nobody on the network is told the name.") }
        else if self.found_as.is_empty() { String::from("Others find it once the network is up and the name is free.") }
        else { format!("Others find it as {}.", self.found_as) }
    }

    /// What sets the clock.
    pub fn about_clock(&self) -> String {
        if self.net_clock && !self.clock_trouble.is_empty() { format!("{}: {}.", self.server, self.clock_trouble) }
        else if !self.clock_set.is_empty() { format!("Set {}.", self.clock_set) }
        else if self.net_clock { format!("{} is asked for the time.", self.server) }
        else { String::from("The computer's own clock is not checked.") }
    }

    /// The zone in use for a person: how far it is from UTC, and when that changes.
    pub fn about_zone(&self) -> String {
        let Some(z) = zones::find(&self.zone) else { return String::new() };
        let (m, next) = z.at(self.now);
        match next {
            Some(t) => {
                // The day by the clock before the change.
                let c = zones::civil(t, m);
                format!("{} now, {} from {}", intl::tz_text(m), intl::tz_text(z.offset(t)), locale().date(c.year, c.month, c.day))
            }
            None => format!("{} all year", intl::tz_text(m)),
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
pub fn zone_rect(w: f32) -> Rect { Rect::new(right(w), TOP, half(w), 60.0) }
pub fn search_rect(w: f32) -> Rect { Rect::new(right(w), TOP + 70.0, half(w), 30.0) }
pub fn row_rect(w: f32, slot: usize) -> Rect { Rect::new(right(w), TOP + 108.0 + slot as f32 * ROW_H, half(w), ROW_H - 2.0) }
pub fn capacity(h: f32) -> usize { ((h - TOP - 108.0 - 32.0) / ROW_H).max(1.0) as usize }

/// As much of `t` as is `w` wide; the end of it for what is being typed.
fn fit(f: &mut Fonts, face: Face, size: f32, t: &str, w: f32, end: bool) -> String {
    let mut t = String::from(t);
    while !t.is_empty() && f.measure(face, size, &t, 0.0) > w { if end { t.remove(0); } else { t.pop(); } }
    t
}

/// A field with what was typed in it, or a word on what it is for.
pub(crate) fn field(cv: &mut Canvas, f: &mut Fonts, r: Rect, text: &str, hint: &str, typing: bool, acc: Color, pal: &Pal) {
    cv.fill_rrect(r.x, r.y, r.w, r.h, 12.0, pal.card, 1.0);
    cv.stroke_rrect(r.x, r.y, r.w, r.h, 12.0, 1.0, if typing { acc } else { pal.ink3 }, if typing { 0.8 } else { 0.25 });
    let y = r.y + r.h * 0.5 + 4.5;
    if text.is_empty() && !hint.is_empty() { f.draw(cv, Face::Regular, T_BODY, r.x + 14.0, y, hint, pal.ink3, 1.0, 0.0); return; }
    let t = fit(f, Face::Regular, T_BODY, text, r.w - 30.0, true);
    f.draw(cv, Face::Regular, T_BODY, r.x + 14.0, y, &t, pal.ink, 1.0, 0.0);
    if typing { cv.fill_rect((r.x + 15.0 + f.measure(Face::Regular, T_BODY, &t, 0.0)) as i32, (r.y + r.h * 0.5 - 8.0) as i32, 1, 16, acc, 1.0); }
}

pub fn draw(cv: &mut Canvas, f: &mut Fonts, s: &RegionState, layout: &str, admin: bool, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let l = locale();
    for (r, name, value) in [(language_rect(w), Msg::LanguageFormats, l.name), (keyboard_rect(w), Msg::KeyboardLayout, layout)] {
        cv.fill_rrect(r.x, r.y, r.w, r.h, 14.0, pal.card, 1.0);
        f.draw(cv, Face::Regular, T_BODY, r.x + 16.0, r.y + 28.0, msg(&l, name), pal.ink, 1.0, 0.0);
        f.draw_right(cv, Face::Semibold, T_BODY, r.x + r.w - 40.0, r.y + 28.0, value, pal.ink2, 1.0);
        f.draw_right(cv, Face::Regular, T_BODY, r.x + r.w - 16.0, r.y + 28.0, "\u{2192}", pal.ink3, 1.0);
    }
    let r = language_rect(w);
    if s.now > 0 { f.draw(cv, Face::Regular, T_SMALL, r.x + 16.0, r.y + 60.0, &s.example(), pal.ink2, 1.0, 0.0); }

    let r = name_rect(w);
    f.draw(cv, Face::Semibold, T_SECTION, 24.0, r.y - 12.0, msg(&l, Msg::ComputerName), pal.ink, 1.0, 0.0);
    field(cv, f, r, s.name.as_deref().unwrap_or(&s.hostname), "", s.name.is_some(), acc, pal);
    let b = rename_rect(w);
    let on = admin && s.new_name().is_some();
    cv.fill_rrect(b.x, b.y, b.w, b.h, 12.0, if on { mix(acc, BLACK, 0.30) } else { pal.card }, 1.0);
    f.draw_centered(cv, Face::Semibold, T_BODY, b.x + b.w * 0.5, b.y + 23.5, "Rename", if on { WHITE } else { pal.ink3 }, 1.0);
    let note = if admin { "Letters, digits and dashes. The Terminal shows it." } else { "An administrator can change the name, the clock and the time zone." };
    let mut y = r.y + r.h + 20.0;
    for t in f.wrap(Face::Regular, T_SMALL, note, half(w) - 16.0) { f.draw(cv, Face::Regular, T_SMALL, 24.0, y, &t, pal.ink3, 1.0, 0.0); y += 16.0; }

    for (r, name, about, on) in [(share_rect(w), Msg::OnTheNetwork, s.about_name(), s.shared), (clock_rect(w), Msg::NetworkClock, s.about_clock(), s.net_clock)] {
        cv.fill_rrect(r.x, r.y, r.w, r.h, 14.0, pal.card, 1.0);
        let name = fit(f, Face::Regular, T_BODY, msg(&l, name), r.w - 90.0, false);
        f.draw(cv, Face::Regular, T_BODY, r.x + 16.0, r.y + 26.0, &name, pal.ink, 1.0, 0.0);
        let about = fit(f, Face::Regular, T_SMALL, &about, r.w - 32.0, false);
        f.draw(cv, Face::Regular, T_SMALL, r.x + 16.0, r.y + 48.0, &about, pal.ink2, 1.0, 0.0);
        crate::sysui::toggle(cv, Rect::new(r.x + r.w - 62.0, r.y + 9.0, 46.0, 24.0), on, !admin, acc, pal);
    }

    let r = zone_rect(w);
    cv.fill_rrect(r.x, r.y, r.w, r.h, 14.0, pal.card, 1.0);
    f.draw(cv, Face::Regular, T_BODY, r.x + 16.0, r.y + 26.0, msg(&l, Msg::TimeZone), pal.ink, 1.0, 0.0);
    let label = f.measure(Face::Regular, T_BODY, msg(&l, Msg::TimeZone), 0.0);
    let name = fit(f, Face::Semibold, T_BODY, &s.zone, r.w - 48.0 - label, false);
    f.draw_right(cv, Face::Semibold, T_BODY, r.x + r.w - 16.0, r.y + 26.0, &name, pal.ink2, 1.0);
    f.draw(cv, Face::Regular, T_SMALL, r.x + 16.0, r.y + 46.0, &s.about_zone(), pal.ink3, 1.0, 0.0);
    field(cv, f, search_rect(w), &s.query, "Search for a city, or UTC+2", !s.query.is_empty(), acc, pal);
    if s.shown.is_empty() { f.draw(cv, Face::Regular, T_BODY, right(w) + 14.0, row_rect(w, 0).y + 19.0, "No time zone has that in its name.", pal.ink3, 1.0, 0.0); }
    for (slot, (i, (name, m))) in s.shown.iter().enumerate().skip(s.top).take(capacity(h)).enumerate() {
        let r = row_rect(w, slot);
        let used = *name == s.zone;
        cv.fill_rrect(r.x, r.y, r.w, r.h, 9.0, if i == s.at { mix(acc, pal.card, 0.70) } else { pal.card }, 1.0);
        if used { cv.fill_circle(r.x + 13.0, r.y + r.h * 0.5, 3.5, if i == s.at { pal.ink } else { acc }, 1.0); }
        let t = fit(f, Face::Regular, T_BODY, &name.replace('_', " "), r.w - 120.0, false);
        f.draw(cv, if used { Face::Semibold } else { Face::Regular }, T_BODY, r.x + 24.0, r.y + 18.5, &t, pal.ink, 1.0, 0.0);
        f.draw_right(cv, Face::Regular, T_SMALL, r.x + r.w - 14.0, r.y + 18.5, &intl::tz_text(*m), pal.ink2, 1.0);
    }
    if !s.msg.is_empty() { f.draw(cv, Face::Regular, T_SMALL, 24.0, h - 14.0, &s.msg, if s.ok { pal.ink2 } else { ROSE }, 1.0, 0.0); }
}
