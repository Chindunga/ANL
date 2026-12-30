//! Settings > Backups: where they go, how often, and the snapshots to restore from. While they are off, an administrator
//! chooses a disk and a passphrase here and turns them on; the others see how it is.
use crate::canvas::{Canvas, Color};
use crate::desktop::Rect;
use crate::provider::{BackupDisk, Backups, Secret, Vol};
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::string::String;
use alloc::vec::Vec;

/// The page's number among those of Settings.
pub const PAGE: usize = 5;
pub const LEAST: usize = 8;
const MOST: usize = 128;
/// Minutes from one backup to the next, as they can be chosen here. (The Terminal takes any.)
const EVERY: [u32; 5] = [60, 180, 720, 1440, 10080];

/// One snapshot row of `backup list`: its number (1 is the oldest), time, files the person may see, size.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snap { pub n: u32, pub when: String, pub files: String, pub size: String }

#[derive(Clone, PartialEq)]
pub enum Work { Backup, Restore { from: u32, to: String } }

/// What is done with them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act { Now, Restore, Off }

#[derive(Default)]
pub struct State {
    pub now: Backups,
    /// The disks when it was last asked.
    pub vols: Vec<Vol>,
    pub snaps: Vec<Snap>,
    pub sel: usize,
    /// The chosen one of the disks, and the passphrase that is typed, twice where it is a new one.
    pub disk: usize,
    pub pass: Secret,
    pub again: Secret,
    /// Off was pressed once: the next time it is meant.
    pub off: bool,
    /// Why there is no list, or the result of the last action.
    pub msg: String,
    pub msg_ok: bool,
    /// Asked for here and going on; and when to look again how it is.
    pub work: Option<Work>,
    pub look: u64,
}

impl State {
    /// Reads `backup list` output; the header and notes are skipped, newest snapshot first.
    pub fn parse_list(lines: &[String]) -> Vec<Snap> {
        let mut v: Vec<Snap> = lines.iter().filter_map(|l| {
            let t: Vec<&str> = l.split_whitespace().collect();
            let n = t.first()?.parse::<u32>().ok()?;
            if t.len() < 5 || t[3] == "damaged" { return Some(Snap { n, when: t[1..t.len().min(3)].join(" "), files: String::from(tr("damaged")), size: String::new() }); }
            Some(Snap { n, when: alloc::format!("{} {}", t[1], t[2]), files: String::from(t[3]), size: t[4..].join(" ") })
        }).collect();
        v.reverse();
        v
    }

    /// Nothing that was typed stays. (With room for all of it: a field that grows would leave copies behind.)
    pub fn forget(&mut self) {
        for f in [&mut self.pass, &mut self.again] { *f = Secret::new(String::with_capacity(4 * MOST)); }
        self.off = false;
    }

    pub fn chosen(&self) -> Option<&BackupDisk> { self.now.disks.get(self.disk) }
    /// The passphrase is typed a second time: there are no backups yet that it has to open.
    pub fn twice(&self) -> bool { self.chosen().is_some_and(|d| !d.has) }
    /// The form is there.
    pub fn asks(&self, admin: bool) -> bool { admin && !self.now.on && !self.now.disks.is_empty() }
    pub fn ready(&self) -> bool { self.chosen().is_some() && self.pass.chars().count() >= LEAST && (!self.twice() || *self.pass == *self.again) }

    /// One more letter of the passphrase, or of the second one.
    pub fn letter(&mut self, second: bool, c: char) -> bool {
        let f = if second { &mut self.again } else { &mut self.pass };
        // (The Terminal could not say one with a line break or a tab in it.)
        if c.is_control() || f.chars().count() >= MOST { return false; }
        f.push(c);
        true
    }

    /// What is to be known about the passphrase, or what is wrong with it so far.
    pub fn about_pass(&self) -> &'static str {
        if !self.again.is_empty() && self.twice() && *self.pass != *self.again { return tr("The two are not the same."); }
        if !self.pass.is_empty() && self.pass.chars().count() < LEAST { return tr("At least 8 characters."); }
        if !self.twice() { return tr("This disk has backups of this computer. They go on with their passphrase."); }
        tr("At least 8 characters. Keep it: only with it can another computer open these backups.")
    }

    /// The state in a few words, and more about it; false where it needs something.
    pub fn told(&self, admin: bool) -> (&'static str, String, bool) {
        let n = &self.now;
        if !n.on {
            let more = if !admin { tr("An administrator turns them on here.") } else if n.disks.is_empty() { tr("Connect a disk for them: it shows here.") } else { tr("Older versions of everybody's files are kept on another disk, encrypted.") };
            return (tr("Backups are off"), String::from(more), true);
        }
        if n.disk.is_empty() { return (tr("The backup disk is not connected"), String::from(tr("Connect it: the next backup is made by itself.")), false); }
        if !n.open { return (tr("Backups wait for an administrator"), String::from(tr("They go on when an administrator has signed in once.")), false); }
        let last = if n.last.is_empty() { String::from(tr("none yet")) } else { tf("last {}", &[&n.last]) };
        if !n.trouble.is_empty() { return (tr("The last backup went wrong"), said(&n.trouble), false); }
        (tr("Backups are on"), alloc::format!("{}  ·  {}", tf("To {}", &[&n.disk]), last), true)
    }

    pub fn form(&self, w: f32, h: f32) -> [Rect; 3] { form(w, h, self.now.disks.len(), self.twice()) }

    /// The next choice of how often, or the one before.
    pub fn next_every(&self, back: bool) -> u32 {
        let now = self.now.every;
        let next = if back { EVERY.iter().rev().find(|&&e| e < now) } else { EVERY.iter().find(|&&e| e > now) };
        *next.unwrap_or(if back { &EVERY[EVERY.len() - 1] } else { &EVERY[0] })
    }

    pub fn actions(&self, admin: bool) -> [(Act, &'static str, bool); 3] {
        let free = self.work.is_none();
        [(Act::Now, tr("Back up now"), admin && free && self.now.open && !self.now.disk.is_empty()), (Act::Restore, tr("Restore home folder"), free && !self.snaps.is_empty()),
            (Act::Off, if self.off { tr("Really turn off") } else { tr("Turn off") }, admin)]
    }
}

/// What the service said came of something, a sentence for each part of it.
pub fn said(text: &str) -> String {
    let all = |t: &str| t.split("; ").map(told).collect::<Vec<_>>().join("; ");
    if let Some(why) = text.strip_prefix("backup failed: ") { return tf("The backup failed: {}", &[&all(why)]); }
    if let Some(why) = text.strip_prefix("backup postponed: ") { return tf("The backup waits: {}", &[&all(why)]); }
    capital(&all(text))
}

/// How often, in words.
pub fn every(min: u32) -> String {
    match min {
        60 => String::from(tr("Every hour")),
        1440 => String::from(tr("Every day")),
        10080 => String::from(tr("Every week")),
        m if m % 60 == 0 => tf("Every {} hours", &[&(m / 60)]),
        m => tf("Every {} minutes", &[&m]),
    }
}

/// "exFAT · 3 GiB free", and that there are backups on it.
pub fn about_disk(d: &BackupDisk) -> String {
    let t = alloc::format!("{}  ·  {}", d.fs, tf("{} free", &[&d.free]));
    if d.has { alloc::format!("{}  ·  {}", tr("has backups"), t) } else { t }
}

const TOP: f32 = TITLE_H + 44.0;
const ROW_H: f32 = 34.0;
const DISK_H: f32 = 38.0;
pub fn card_rect(w: f32) -> Rect { Rect::new(16.0, TOP, w - 32.0, 76.0) }
pub fn every_rect(w: f32) -> Rect { Rect::new(16.0, TOP + 86.0, w - 32.0, 40.0) }
/// Back up now, Restore home folder (from the selected snapshot), Turn off.
pub fn buttons(w: f32) -> [Rect; 3] {
    let bw = (w - 32.0 - 20.0) / 3.0;
    [0, 1, 2].map(|k| Rect::new(16.0 + k as f32 * (bw + 10.0), TOP + 136.0, bw, 34.0))
}
fn list_top() -> f32 { TOP + 214.0 }
pub fn row_rect(w: f32, slot: usize) -> Rect { Rect::new(16.0, list_top() + slot as f32 * ROW_H, w - 32.0, ROW_H - 2.0) }
pub fn capacity(h: f32) -> usize { ((h - list_top() - 36.0) / ROW_H).max(1.0) as usize }
/// The first snapshot, or disk, that shows.
pub fn first(sel: usize, cap: usize) -> usize { sel.saturating_sub(cap.saturating_sub(1)) }

pub fn disk_rect(w: f32, slot: usize) -> Rect { Rect::new(16.0, TOP + 114.0 + slot as f32 * DISK_H, w - 32.0, DISK_H - 4.0) }
pub fn disk_capacity(h: f32) -> usize { ((form_top(h) - 8.0 - TOP - 114.0) / DISK_H).max(1.0) as usize }
fn form_top(h: f32) -> f32 { h - 122.0 }
const GO_W: f32 = 124.0;
/// Below the disks: the passphrase, the same again, and Turn on. The first has all the room where there is no second.
pub fn form(w: f32, h: f32, disks: usize, twice: bool) -> [Rect; 3] {
    let all = w - 32.0 - GO_W - 10.0;
    let half = (all - 10.0) * 0.5;
    let y = form_top(h).min(disk_rect(w, disks).y + 14.0) + 24.0;
    [Rect::new(16.0, y, if twice { half } else { all }, 38.0), Rect::new(26.0 + half, y, half, 38.0), Rect::new(w - 16.0 - GO_W, y, GO_W, 38.0)]
}

/// `typing`: which of the two fields the keyboard is in.
pub fn draw(cv: &mut Canvas, f: &mut Fonts, s: &State, admin: bool, typing: Option<bool>, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let button = |cv: &mut Canvas, f: &mut Fonts, r: Rect, name: &str, on: Press| {
        let name = f.fit(Face::Semibold, T_BODY, name, r.w - 12.0, "\u{2026}");
        if on != Press::Not { return crate::sysui::button(cv, f, r, &name, on == Press::Loud, false, acc, pal); }
        let ink = cv.choice(r.x, r.y, r.w, r.h, 9.0, false, acc, 0.30, pal.ink3, pal);
        f.draw_in(cv, Face::Semibold, T_BODY, (r.x, r.w), r.y + r.h * 0.5 + 4.5, &name, ink, 1.0);
    };
    let c = card_rect(w);
    cv.card(c.x, c.y, c.w, c.h, 14.0, pal);
    crate::icons::page(cv, PAGE, c.x + 38.0, c.y + c.h * 0.5, 42.0);
    let (title, more, well) = s.told(admin);
    let title = f.fit(Face::Semibold, T_SECTION, title, c.w - 90.0, "\u{2026}");
    // (What went wrong may take two lines.)
    let lines = f.wrap(Face::Regular, T_BODY, &more, c.w - 90.0);
    let two = lines.len() > 1;
    f.draw(cv, Face::Semibold, T_SECTION, c.x + 74.0, c.y + if two { 25.0 } else { 33.0 }, &title, pal.ink, 1.0, 0.0);
    let ink = if well { pal.ink2 } else { pal.warn };
    f.draw(cv, Face::Regular, T_BODY, c.x + 74.0, c.y + if two { 45.0 } else { 54.0 }, lines.first().map_or("", |l| l), ink, 1.0, 0.0);
    if two {
        let rest = f.fit(Face::Regular, T_BODY, &lines[1..].join(" "), c.w - 90.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_BODY, c.x + 74.0, c.y + 63.0, &rest, ink, 1.0, 0.0);
    }
    if s.now.on { draw_on(cv, f, s, admin, &button, acc, pal); } else if s.asks(admin) { draw_off(cv, f, s, typing, &button, acc, pal); }
    if !s.msg.is_empty() {
        let r = msg_rect(s, admin, w, h);
        let t = f.fit(Face::Regular, T_SMALL, &said(&s.msg), r.w - 16.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_SMALL, r.x + 8.0, r.y + 14.0, &t, if s.msg_ok { pal.good } else { pal.bad }, 1.0, 0.0);
    }
}

/// Where what was done, or went wrong, is said: at the foot of the page, but below the passphrase where one is asked for, in place of
/// what is said about it else.
pub fn msg_rect(s: &State, admin: bool, w: f32, h: f32) -> Rect {
    let y = if s.asks(admin) { let [one, ..] = s.form(w, h); one.y + one.h + 4.0 } else { h - 29.0 };
    Rect::new(16.0, y, w - 32.0, 20.0)
}

#[derive(Clone, Copy, PartialEq)]
enum Press { Not, Quiet, Loud }
type Button<'a> = &'a dyn Fn(&mut Canvas, &mut Fonts, Rect, &str, Press);

fn draw_on(cv: &mut Canvas, f: &mut Fonts, s: &State, admin: bool, button: Button, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let r = every_rect(w);
    cv.card(r.x, r.y, r.w, r.h, 12.0, pal);
    let wide = f.draw_right(cv, Face::Semibold, T_BODY, r.x + r.w - if admin { 40.0 } else { 16.0 }, r.y + 25.0, &every(s.now.every), pal.ink2, 1.0);
    if admin { f.draw_right(cv, Face::Regular, T_BODY, r.x + r.w - 16.0, r.y + 25.0, "\u{2192}", pal.ink3, 1.0); }
    let name = f.fit(Face::Regular, T_BODY, tr("How often"), r.w - 66.0 - wide, "\u{2026}");
    f.draw(cv, Face::Regular, T_BODY, r.x + 16.0, r.y + 25.0, &name, pal.ink, 1.0, 0.0);
    for (r, (act, name, on)) in buttons(w).into_iter().zip(s.actions(admin)) {
        // One of them stands out: what is done most, or what was begun.
        let loud = act == if s.off { Act::Off } else { Act::Now };
        button(cv, f, r, name, if !on { Press::Not } else if loud { Press::Loud } else { Press::Quiet });
    }
    let y = list_top();
    f.draw(cv, Face::Semibold, T_SECTION, 24.0, y - 13.0, tr("Snapshots"), pal.ink, 1.0, 0.0);
    if s.snaps.is_empty() { f.draw(cv, Face::Regular, T_BODY, 24.0, y + 20.0, tr("No snapshots to show."), pal.ink3, 1.0, 0.0); }
    let cap = capacity(h);
    for (slot, (i, sn)) in s.snaps.iter().enumerate().skip(first(s.sel, cap)).take(cap).enumerate() {
        let r = row_rect(w, slot);
        let sel = i == s.sel;
        cv.row(r.x, r.y, r.w, r.h, 10.0, sel, acc, pal);
        f.draw(cv, Face::Semibold, T_BODY, r.x + 14.0, r.y + 21.0, &alloc::format!("#{}", sn.n), if sel { pal.ink2 } else { pal.ink3 }, 1.0, 0.0);
        f.draw(cv, Face::Regular, T_BODY, r.x + 64.0, r.y + 21.0, &sn.when, pal.ink, 1.0, 0.0);
        let right = if sn.size.is_empty() { sn.files.clone() } else { alloc::format!("{}  ·  {}", tf("{} files", &[&sn.files]), sn.size) };
        f.draw_right(cv, Face::Regular, T_BODY, r.x + r.w - 14.0, r.y + 21.0, &right, pal.ink2, 1.0);
    }
}

fn draw_off(cv: &mut Canvas, f: &mut Fonts, s: &State, typing: Option<bool>, button: Button, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    f.draw(cv, Face::Semibold, T_SECTION, 24.0, disk_rect(w, 0).y - 12.0, &told("Disk"), pal.ink, 1.0, 0.0);
    let cap = disk_capacity(h);
    for (slot, (i, d)) in s.now.disks.iter().enumerate().skip(first(s.disk, cap)).take(cap).enumerate() {
        let r = disk_rect(w, slot);
        cv.row(r.x, r.y, r.w, r.h, 10.0, i == s.disk, acc, pal);
        crate::icons::disk(cv, r.x + 23.0, r.y + r.h * 0.5, 19.0, pal.ink2, 1.0);
        let wide = f.draw_right(cv, Face::Regular, T_BODY, r.x + r.w - 14.0, r.y + 21.5, &about_disk(d), pal.ink2, 1.0);
        let name = f.fit(Face::Semibold, T_BODY, &d.name, r.w - 74.0 - wide, "\u{2026}");
        f.draw(cv, Face::Semibold, T_BODY, r.x + 44.0, r.y + 21.5, &name, pal.ink, 1.0, 0.0);
    }
    let twice = s.twice();
    let [one, two, go] = s.form(w, h);
    f.draw(cv, Face::Semibold, T_SECTION, 24.0, one.y - 12.0, tr("Passphrase"), pal.ink, 1.0, 0.0);
    // (As many dots as fit: how many there are is no secret here.)
    let dots = |n: usize| "\u{2022}".repeat(n);
    crate::region::field(cv, f, one, &dots(s.pass.chars().count()), tr("Passphrase"), typing == Some(false), acc, pal);
    if twice { crate::region::field(cv, f, two, &dots(s.again.chars().count()), tr("The same again"), typing == Some(true), acc, pal); }
    button(cv, f, go, tr("Turn on"), if s.ready() { Press::Loud } else { Press::Not });
    if s.msg.is_empty() {
        let t = f.fit(Face::Regular, T_SMALL, s.about_pass(), w - 48.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_SMALL, 24.0, one.y + one.h + 18.0, &t, pal.ink2, 1.0, 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn off(has: bool) -> State {
        let mut s = State { now: Backups { disks: vec![BackupDisk { at: "vault".into(), name: "Vault".into(), fs: "exFAT".into(), free: "3 GiB".into(), has }], ..Default::default() }, ..Default::default() };
        s.forget();
        s
    }
    fn typed(s: &mut State, second: bool, t: &str) { for c in t.chars() { assert!(s.letter(second, c)); } }

    #[test]
    fn a_new_passphrase_is_typed_twice_and_an_old_one_once() {
        let mut s = off(false);
        assert!(s.asks(true) && !s.asks(false) && s.twice() && !s.ready());
        typed(&mut s, false, "seven 7");
        typed(&mut s, true, "seven 7");
        assert!(!s.ready() && s.about_pass().starts_with("At least"));
        typed(&mut s, false, "!");
        assert!(!s.ready() && s.about_pass().contains("not the same"));
        typed(&mut s, true, "!");
        assert!(s.ready() && s.about_pass().contains("Keep it"));
        s.forget();
        assert!(s.pass.is_empty() && s.again.is_empty() && !s.ready());
        let mut s = off(true);
        typed(&mut s, false, "eight ch");
        assert!(s.ready() && !s.twice() && s.about_pass().contains("go on with"));
        assert!(!s.letter(false, '\n') && !s.letter(false, '\t'));
        for _ in 8..MOST { assert!(s.letter(false, '\u{1f511}')); }
        assert!(!s.letter(false, 'x') && s.pass.len() <= 4 * MOST);
    }

    #[test]
    fn how_often_goes_round() {
        let at = |every| State { now: Backups { on: true, every, ..Default::default() }, ..Default::default() };
        assert_eq!([60, 180, 720, 1440, 10080, 45, 90].map(|m| at(m).next_every(false)), [180, 720, 1440, 10080, 60, 60, 180]);
        assert_eq!([60, 180, 720, 1440, 10080, 45, 90].map(|m| at(m).next_every(true)), [10080, 60, 180, 720, 1440, 10080, 60]);
        assert_eq!([60, 180, 1440, 10080, 45, 90].map(every), ["Every hour", "Every 3 hours", "Every day", "Every week", "Every 45 minutes", "Every 90 minutes"]);
    }

    #[test]
    fn the_state_says_what_is_missing() {
        let mut s = State { now: Backups { on: true, disk: "Vault".into(), open: true, every: 60, ..Default::default() }, ..Default::default() };
        assert_eq!(s.told(true), ("Backups are on", "To Vault  ·  none yet".into(), true));
        s.now.last = "2026-12-30 05:10".into();
        assert_eq!(s.told(false).1, "To Vault  ·  last 2026-12-30 05:10");
        s.now.trouble = "backup failed: the disk is full".into();
        assert!(!s.told(true).2 && s.told(true).1 == "The backup failed: the disk is full");
        assert_eq!(said("backup 2026-12-30 05:10: 14 files (2 new, 12 unchanged), 1 KiB written; 3 unreadable"), "Backup 2026-12-30 05:10: 14 files (2 new, 12 unchanged), 1 KiB written; 3 unreadable");
        s.now.open = false;
        assert!(!s.told(true).2 && s.told(true).0.contains("administrator") && !s.actions(true)[0].2);
        s.now.disk.clear();
        assert!(s.told(true).0.contains("not connected") && s.actions(true)[2].2 && !s.actions(false)[2].2);
        assert!(State::default().told(true).1.contains("Connect a disk") && State::default().told(false).1.contains("administrator") && off(false).told(true).1.contains("encrypted"));
    }

    #[test]
    fn everything_is_apart_and_inside_the_window() {
        for (w, h) in [(664.0, 580.0), (544.0, 432.0), (1280.0, 760.0)] {
            let on: Vec<Rect> = [card_rect(w), every_rect(w)].into_iter().chain(buttons(w)).chain((0..capacity(h)).map(|k| row_rect(w, k))).collect();
            let form = |disks: usize, twice| -> Vec<Rect> { [card_rect(w)].into_iter().chain(super::form(w, h, disks, twice).into_iter().enumerate().filter(|f| twice || f.0 != 1).map(|f| f.1)).chain((0..disk_capacity(h).min(disks)).map(|k| disk_rect(w, k))).collect() };
            for all in [on, form(1, true), form(2, false), form(30, true)] {
                for (k, a) in all.iter().enumerate() {
                    assert!(a.x >= 16.0 && a.y >= TITLE_H + 32.0 && a.x + a.w <= w - 15.9 && a.y + a.h <= h - 28.0, "{w}x{h}: {a:?}");
                    for b in &all[k + 1..] { assert!(a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y, "{w}x{h}: {a:?} {b:?}"); }
                }
            }
        }
    }
}
