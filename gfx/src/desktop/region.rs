//! What is done in Settings > Region (`crate::region` has its layout and what it says).
use super::controls::{At, MAIN, NAME, SEARCH, WHEN};
use super::*;
use crate::region::{self, PAGE};

/// How long the settings service may take for a change, and how often it is looked for.
const TAKES_MS: u64 = 5000;
const LOOK_MS: u64 = 200;
/// How long the network may take to say what others find the computer by: it asks first whether the name is free, which
/// is again a question for each name another machine has. A server that is asked for the time has as long.
const NAMED_MS: u64 = 15_000;

impl Desktop {
    /// Asks the system for its settings. What is being typed stays.
    pub(super) fn refresh_region(&mut self, p: &mut dyn Provider) {
        let s = &mut self.settings.region;
        s.found_as.clear();
        s.clock_set.clear();
        s.clock_trouble.clear();
        s.now_at = self.now;
        for (k, v) in p.config() {
            match k.as_str() {
                "hostname" => s.hostname = v,
                "timezone" => s.zone = v,
                "discoverable" => s.shared = v == "on",
                "found-as" => s.found_as = v,
                "network-time" => s.net_clock = v == "on",
                "time-server" => s.server = v,
                "clock-set" => s.clock_set = v,
                "clock-trouble" => s.clock_trouble = v,
                "now" => s.now = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        s.find();
        self.region_show();
        self.mark_content(App::Settings);
    }

    /// Settings goes to the page: as the system is now.
    pub(super) fn open_region(&mut self, p: &mut dyn Provider) {
        let now = self.now;
        self.settings.region = region::RegionState { asked: self.settings.region.asked.take(), net: Some((now + NAMED_MS, now + LOOK_MS)), keys: self.typing.keys, turn: self.key_for("keyboard"), ..Default::default() };
        self.refresh_region(p);
        self.region_middle();
    }

    /// The one in use is shown with some of its neighbours before it.
    fn region_middle(&mut self) {
        let cap = region::capacity(self.idx(App::Settings).map_or(560.0, |i| self.wins[i].r.h));
        let s = &mut self.settings.region;
        s.top = s.at.saturating_sub(cap / 2).min(s.shown.len().saturating_sub(cap));
    }

    /// The list has the keyboard layouts from now on, or the time zones again.
    pub(super) fn region_keyboards(&mut self, on: bool) {
        let s = &mut self.settings.region;
        s.boards = on;
        s.query.clear();
        s.msg.clear();
        s.find();
        self.region_middle();
        self.trace.push(format!("region: list of {}", if on { "keyboards" } else { "time zones" }));
        self.mark_content(App::Settings);
    }

    /// The zone the keyboard is at comes into the list's view.
    fn region_show(&mut self) {
        let cap = region::capacity(self.idx(App::Settings).map_or(560.0, |i| self.wins[i].r.h));
        let s = &mut self.settings.region;
        if s.at < s.top { s.top = s.at; }
        if s.at >= s.top + cap { s.top = s.at + 1 - cap; }
    }

    pub(super) fn region_focus(&mut self, id: u8, ring: bool) { if let Some(i) = self.idx(App::Settings) { self.wins[i].at = At { id: Some(id), item: 0, ring }; } }

    fn region_ask(&mut self, key: &'static str, value: String, p: &mut dyn Provider) {
        let result = p.config_set(key, &value);
        self.trace.push(format!("region: {} {}: {}", key, value, if result.is_ok() { "asked" } else { "refused" }));
        let s = &mut self.settings.region;
        (s.ok, s.msg) = match result {
            Ok(_) => { s.asked = Some((key, value, self.now + TAKES_MS, self.now)); (true, String::new()) }
            Err(e) => (false, e),
        };
        self.mark_content(App::Settings);
    }

    /// The settings service was asked for a change: whether the system has it now.
    pub(super) fn region_tick(&mut self, now: u64, p: &mut dyn Provider) -> bool {
        let named = self.region_named(now, p) | self.region_minute(now);
        let Some((key, value, until, _)) = self.settings.region.asked.take_if(|a| now >= a.3) else { return named };
        let has = p.config().iter().any(|(k, v)| k == key && *v == value);
        if !has && now < until { self.settings.region.asked = Some((key, value, until, now + LOOK_MS)); return named; }
        self.trace.push(format!("region: {} {}: {}", key, value, if has { "done" } else { "not taken" }));
        let s = &mut self.settings.region;
        s.ok = has;
        let msg = match (has, key) {
            (true, "discoverable" | "network-time") => { s.net = Some((now + NAMED_MS, now)); String::new() }
            (true, "timezone") => { s.query.clear(); tf("The time zone is {} now.", &[&(value.replace('_', " "))]) }
            (true, _) => {
                s.name = None;
                s.net = Some((now + NAMED_MS, now));
                // The Terminal says on which computer it is.
                self.term.prompt = p.prompt();
                tf("The computer is called {} now.", &[&value])
            }
            (false, _) => String::from(tr("The settings service did not take the change. Try again.")),
        };
        self.settings.region.msg = msg;
        self.mark_content(App::Terminal);
        self.refresh_region(p);
        true
    }

    /// The page's clock goes on while it is there.
    fn region_minute(&mut self, now: u64) -> bool {
        let s = &mut self.settings.region;
        let secs = (now.saturating_sub(s.now_at) / 1000) as i64;
        if self.settings.page != PAGE || s.now == 0 || (s.now + secs) / 60 == s.now / 60 { return false; }
        (s.now, s.now_at) = (s.now + secs, s.now_at + secs as u64 * 1000);
        self.mark_content(App::Settings);
        self.idx(App::Settings).is_some()
    }

    /// The network finds out whether the name is free, and what time it is: what it says is shown when it says it.
    fn region_named(&mut self, now: u64, p: &mut dyn Provider) -> bool {
        let Some((until, _)) = self.settings.region.net.take_if(|n| now >= n.1) else { return false };
        let all = p.config();
        let now_is = |key: &str| all.iter().find(|(k, _)| k == key).map_or(String::new(), |k| k.1.clone());
        let (name, set, trouble) = (now_is("found-as"), now_is("clock-set"), now_is("clock-trouble"));
        let s = &mut self.settings.region;
        // Without the page nobody looks.
        if now < until && self.settings.page == PAGE { s.net = Some((until, now + LOOK_MS * 2)); }
        if name != s.found_as {
            self.trace.push(if name.is_empty() { String::from("region: no name on the network") } else { format!("region: found as {}", name) });
            s.found_as = name;
        } else if (&set, &trouble) == (&s.clock_set, &s.clock_trouble) { return false; }
        (s.clock_set, s.clock_trouble) = (set, trouble);
        (s.now, s.now_at) = (all.iter().find(|(k, _)| k == "now").and_then(|k| k.1.parse().ok()).unwrap_or(s.now), now);
        self.mark_content(App::Settings);
        true
    }

    /// Makes the `i`th of the zones shown the system's; or that layout one of the person's, or none of them any more.
    fn region_take(&mut self, i: usize, p: &mut dyn Provider) {
        let s = &mut self.settings.region;
        let Some((name, n)) = s.shown.get(i).cloned() else { return };
        s.at = i;
        if s.boards {
            let l = intl::layout::Layout::from_id(n as u8);
            let want = s.keys.with(l, !s.keys.has(l));
            (s.ok, s.msg) = match want { Some(_) => (true, String::new()), None => (false, String::from(tr("Up to four keyboards, and one of them with the letters a to z."))) };
            if let Some(c) = want { self.run_quiet(&format!("keyboard {}", c.text()), p); }
            self.mark_content(App::Settings);
            return;
        }
        if name == s.zone { s.msg.clear(); self.mark_content(App::Settings); return; }
        self.region_ask("timezone", name, p);
    }

    fn region_rename(&mut self, p: &mut dyn Provider) {
        if let Some(n) = self.settings.region.new_name().map(String::from) { self.region_ask("hostname", n, p); }
    }

    /// The clock gets the date and the time that were chosen. It is the same as `clock set`.
    fn region_set_clock(&mut self, p: &mut dyn Provider) {
        let s = &mut self.settings.region;
        if !s.can_set(p.is_admin()) { return; }
        let Some(when) = s.when.as_mut().map(|w| { w.settle(); w.text() }) else { return };
        let result = p.config_set("clock", &when);
        self.trace.push(format!("region: clock: {}", if result.is_ok() { "asked" } else { "refused" }));
        let s = &mut self.settings.region;
        (s.ok, s.msg) = match result {
            // What the clock says now, it says when it has been set.
            Ok(_) => { s.when = None; s.net = Some((self.now + NAMED_MS, self.now + LOOK_MS)); (true, tf("The clock is set to {}.", &[&when])) }
            Err(e) => (false, e),
        };
        self.mark_content(App::Settings);
    }
    /// The date and the time are changed from now on, at part `i` or where the keyboard was.
    fn region_when(&mut self, i: Option<usize>) {
        let s = &mut self.settings.region;
        let mut w = s.shown_time();
        if let Some(i) = i { w.go(i); }
        s.when = Some(w);
    }

    pub(super) fn region_click(&mut self, lx: f32, ly: f32, r: Rect, p: &mut dyn Provider) {
        if region::language_rect(r.w).contains(lx, ly) { self.next_locale(1, p); }
        else if region::keyboard_rect(r.w).contains(lx, ly) { self.region_keyboards(!self.settings.region.boards); self.region_focus(SEARCH, true); }
        else if region::name_rect(r.w).contains(lx, ly) { self.region_focus(NAME, true); self.mark_content(App::Settings); }
        else if region::rename_rect(r.w).contains(lx, ly) { self.region_rename(p); }
        else if region::share_rect(r.w).contains(lx, ly) { let to = if self.settings.region.shared { "off" } else { "on" }; self.region_ask("discoverable", String::from(to), p); }
        else if region::clock_rect(r.w).contains(lx, ly) { let to = if self.settings.region.net_clock { "off" } else { "on" }; self.region_ask("network-time", String::from(to), p); }
        else if region::when_rect(r.w).contains(lx, ly) {
            if !self.settings.region.can_set(self.admin) { return; }
            // Its parts stand from the left also where the window runs from the right.
            let f = region::when_rect(r.w);
            let lx = if self.turns(App::Settings) { 2.0 * f.x + f.w - lx } else { lx };
            self.region_when(Some((0..5).rev().find(|&i| lx >= region::part_rect(r.w, i).x - 4.0).unwrap_or(0)));
            self.region_focus(WHEN, true);
            self.mark_content(App::Settings);
        }
        else if region::set_rect(r.w).contains(lx, ly) { self.region_set_clock(p); }
        else if region::search_rect(r.w).contains(lx, ly) { self.region_focus(SEARCH, true); self.mark_content(App::Settings); }
        else if let Some(slot) = (0..region::capacity(r.h)).find(|&k| region::row_rect(r.w, k).contains(lx, ly)) { self.region_take(self.settings.region.top + slot, p); }
    }

    /// Whether the keyboard is on the date and time, which go from the left in every language.
    pub(super) fn region_dates(&self) -> bool { self.settings.page == PAGE && self.wins.last().is_some_and(|w| w.at.id == Some(WHEN)) }

    /// A key on the page; `at` is the control the keyboard is on.
    pub(super) fn region_key(&mut self, at: u8, k: Key, p: &mut dyn Provider) -> Redraw {
        let cap = region::capacity(self.idx(App::Settings).map_or(560.0, |i| self.wins[i].r.h));
        let s = &mut self.settings.region;
        let last = s.shown.len().saturating_sub(1);
        match (at, k) {
            (controls::FIRST, _) | (controls::SECOND, _) => {
                let dir = match k { Key::Left => -1, Key::Right | Key::Enter | Key::Char(' ') => 1, _ => return Redraw::None };
                if at == controls::FIRST { self.next_locale(dir, p); }
                else {
                    self.region_keyboards(dir > 0 && !self.settings.region.boards);
                    if self.settings.region.boards { self.region_focus(SEARCH, true); }
                }
            }
            (NAME, Key::Char(c)) => if !s.letter(c) { return Redraw::None; },
            (NAME, Key::Backspace) => { s.name.get_or_insert_with(|| s.hostname.clone()).pop(); }
            (NAME, Key::Escape) if s.name.is_some() => s.name = None,
            (NAME, Key::Enter) => self.region_rename(p),
            (NAME, _) => return Redraw::None,
            (WHEN, Key::Enter) => self.region_set_clock(p),
            (WHEN, Key::Escape) if s.when.is_some() => s.when = None,
            (WHEN, Key::Char(_) | Key::Left | Key::Right | Key::Up | Key::Down) if s.can_set(self.admin) => {
                self.region_when(None);
                let Some(w) = self.settings.region.when.as_mut() else { return Redraw::None };
                match k {
                    Key::Char(c) => { w.key(c); }
                    Key::Left => { let to = w.at.saturating_sub(1); w.go(to); }
                    Key::Right => { let to = w.at + 1; w.go(to); }
                    _ => w.step(k == Key::Up),
                }
            }
            (WHEN, _) => return Redraw::None,
            (_, Key::Char(c)) => { if !s.search(c) { return Redraw::None; } self.region_show(); self.region_focus(SEARCH, true); }
            (_, Key::Backspace | Key::Escape) if !s.query.is_empty() => { if k == Key::Escape { s.query.clear(); } else { s.query.pop(); } s.find(); self.region_show(); self.region_focus(SEARCH, true); }
            (_, Key::Escape) if s.boards => { self.region_keyboards(false); self.region_focus(controls::SECOND, true); }
            (_, Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Home | Key::End) => {
                s.at = match k { Key::Up => s.at.saturating_sub(1), Key::Down => s.at + 1, Key::PageUp => s.at.saturating_sub(cap), Key::PageDown => s.at + cap, Key::Home => 0, _ => last }.min(last);
                self.region_show();
                self.region_focus(MAIN, true);
            }
            (_, Key::Enter) => self.region_take(self.settings.region.at, p),
            _ => return Redraw::None,
        }
        debug_assert!(self.settings.page == PAGE);
        self.mark_content(App::Settings);
        Redraw::Full
    }
}
