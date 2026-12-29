//! What is done in Settings > Printers (`crate::printers` has its layout and what it says).
use super::controls::{At, ADD, FIND, MAIN, NAME, NEARBY};
use super::*;
use crate::printers::{self, PAGE};

/// How often the system is looked at while something is awaited, and otherwise.
const LOOK_MS: u64 = 400;
const REST_MS: u64 = 3_000;
/// How long a printer may take to say what it is, and a search.
const ANSWER_MS: u64 = 10_000;

impl Desktop {
    /// Settings goes to the page: as the system is now.
    pub(super) fn open_printers(&mut self, p: &mut dyn Provider) {
        let s = &mut self.settings.printers;
        (s.asked, s.msg) = (Vec::new(), String::new());
        self.printers_read(p);
        let s = &self.settings.printers;
        self.trace.push(format!("printers: {} known, {} found", s.rows.len(), s.search.found.len()));
    }

    /// Reads the printers again; whether something is different.
    fn printers_read(&mut self, p: &mut dyn Provider) -> bool {
        let rows: Vec<_> = p.printers().into_iter().filter(|r| r.uri.contains("://")).collect();
        let search = p.printers_found();
        let s = &mut self.settings.printers;
        if (&rows, &search) == (&s.rows, &s.search) { return false; }
        if s.search.looking && !search.looking { self.trace.push(format!("printers: the search found {}", search.found.len())); }
        // The chosen one stays chosen wherever it is now.
        let name = s.chosen().map(|r| r.name.clone());
        s.sel = name.and_then(|n| rows.iter().position(|r| r.name == n)).unwrap_or(s.sel).min(rows.len().saturating_sub(1));
        s.near = s.near.min(search.found.len().saturating_sub(1));
        (s.rows, s.search) = (rows, search);
        self.mark_content(App::Settings);
        true
    }

    /// While the page is looked at: one printer after the other is asked what it is, and what is new is shown.
    pub(super) fn printers_tick(&mut self, now: u64, p: &mut dyn Provider) -> bool {
        if self.settings.page != PAGE || self.locked.is_some() || now < self.settings.printers.look { return false; }
        if !self.idx(App::Settings).is_some_and(|i| !self.wins[i].min) { return false; }
        let s = &mut self.settings.printers;
        if let Some(name) = s.rows.iter().find(|r| r.heard.is_empty() && !s.asked.contains(&r.name)).map(|r| r.name.clone()) {
            let _ = p.printer_do(&format!("check {}", name));
            s.asked.push(name);
            s.until = now + ANSWER_MS;
        }
        s.look = now + if s.search.looking || now < s.until { LOOK_MS } else { REST_MS };
        self.printers_read(p)
    }

    /// Something is done with printers: what came of it is said, and shown.
    fn printers_do(&mut self, what: &str, said: impl FnOnce(String) -> String, p: &mut dyn Provider) -> bool {
        let r = p.printer_do(what);
        // A certificate is long; what is done with it is enough.
        self.trace.push(format!("printers: {}: {}", what.splitn(3, ' ').take(2).collect::<Vec<_>>().join(" "), if r.is_ok() { "done" } else { "refused" }));
        let s = &mut self.settings.printers;
        let ok = r.is_ok();
        (s.ok, s.msg) = match r { Ok(t) => (true, said(t)), Err(e) => (false, e) };
        (s.look, s.until) = (self.now, self.now + ANSWER_MS);
        self.printers_read(p);
        self.mark_content(App::Settings);
        ok
    }

    fn printers_find(&mut self, p: &mut dyn Provider) {
        if self.settings.printers.search.looking { return; }
        // What the last search found is not what this one does.
        if self.printers_do("find", |_| String::new(), p) { let s = &mut self.settings.printers; s.search.looking = true; s.search.found.clear(); }
    }

    fn printers_add(&mut self, uri: String, name: String, p: &mut dyn Provider) -> bool {
        if !self.admin || self.settings.printers.known(&uri) { return false; }
        let tls = uri.starts_with("ipps://");
        let done = self.printers_do(&format!("add {} {}", name, uri), |_| if tls { tf("{} was added. Compare its certificate before it is used.", &[&name]) } else { tf("{} was added.", &[&name]) }, p);
        let s = &mut self.settings.printers;
        if done { if let Some(i) = s.rows.iter().position(|r| r.name == name) { s.sel = i; } s.asked.push(name); }
        done
    }

    fn printers_add_near(&mut self, i: usize, p: &mut dyn Provider) {
        let s = &mut self.settings.printers;
        let Some((name, _, uri)) = s.search.found.get(i).cloned() else { return };
        s.near = i;
        let name = printers::name_for(&name, &s.rows);
        self.printers_add(uri, name, p);
    }

    fn printers_add_typed(&mut self, p: &mut dyn Provider) {
        let s = &self.settings.printers;
        let Some(uri) = s.typed() else {
            if !s.address.is_empty() { let s = &mut self.settings.printers; (s.ok, s.msg) = (false, String::from(tr("That is no address of a printer: ipp:// or ipps://, its name, and where it is there."))); }
            return;
        };
        if let Some(i) = s.rows.iter().position(|r| r.uri == uri) {
            // It is there already: that one is shown.
            let s = &mut self.settings.printers;
            (s.sel, s.ok, s.msg) = (i, true, tf("{} has this address already.", &[&s.rows[i].name]));
            s.address.clear();
            self.trace.push(String::from("printers: that address is known"));
            self.mark_content(App::Settings);
            return;
        }
        let name = printers::name_of_address(&uri, &s.rows);
        if self.printers_add(uri, name, p) { self.settings.printers.address.clear(); }
    }

    /// One of the chosen printer's buttons.
    fn printers_action(&mut self, k: usize, p: &mut dyn Provider) {
        let s = &self.settings.printers;
        let ((_, on), Some(r)) = (printers::actions(s, self.admin)[k], s.chosen().cloned()) else { return };
        if !on { return; }
        let n = r.name;
        match (k, printers::trusting(&self.settings.printers)) {
            (0, _) => { self.printers_do(&format!("default {}", n), |_| tf("Documents go to {} when no other is chosen.", &[&n]), p); }
            (1, false) => { self.printers_do(&format!("check {}", n), |_| tf("Asking {} what it is.", &[&n]), p); }
            // The one that is shown, whatever it shows by now.
            (1, _) => { self.printers_do(&format!("trust {} {}", n, r.shown), |_| tf("{} is trusted by its certificate now.", &[&n]), p); }
            _ => { self.printers_do(&format!("remove {}", n), |_| tf("{} was removed.", &[&n]), p); }
        }
    }

    fn printers_focus(&mut self, id: u8, ring: bool) { if let Some(i) = self.idx(App::Settings) { self.wins[i].at = At { id: Some(id), item: 0, ring }; } }

    pub(super) fn printers_click(&mut self, lx: f32, ly: f32, r: Rect, p: &mut dyn Provider) {
        let (w, h) = (r.w, r.h);
        let s = &mut self.settings.printers;
        let top = printers::first(s, h);
        let near = printers::near_first(s, h);
        if let Some(i) = (0..printers::capacity(h)).find(|&k| printers::row_rect(w, k).contains(lx, ly)).map(|k| top + k) {
            if i < s.rows.len() { s.sel = i; s.msg.clear(); }
        } else if let Some(k) = (0..printers::near_capacity(h)).find(|&k| printers::near_rect(w, k).contains(lx, ly)) { self.printers_add_near(near + k, p); }
        else if printers::find_rect(w).contains(lx, ly) { self.printers_find(p); }
        else if let Some(k) = printers::buttons(w, h).iter().position(|b| b.contains(lx, ly)) { self.printers_action(k, p); }
        else if self.admin && printers::address_rect(w, h).contains(lx, ly) { self.printers_focus(NAME, true); }
        else if self.admin && printers::add_rect(w, h).contains(lx, ly) { self.printers_add_typed(p); }
        self.mark_content(App::Settings);
    }

    /// A key on the page; `at` is the control the keyboard is on.
    pub(super) fn printers_key(&mut self, at: u8, k: Key, p: &mut dyn Provider) -> Redraw {
        let s = &mut self.settings.printers;
        let step = |at: usize, n: usize| -> Option<usize> {
            let last = n.checked_sub(1)?;
            Some(match k { Key::Up => at.saturating_sub(1), Key::Down => (at + 1).min(last), Key::Home => 0, Key::End => last, _ => return None })
        };
        match (at, k) {
            (NAME, Key::Char(c)) => if !s.letter(c) { return Redraw::None; },
            (NAME, Key::Backspace) => { s.address.pop(); }
            (NAME, Key::Escape) if !s.address.is_empty() => s.address.clear(),
            (NAME, Key::Enter) => self.printers_add_typed(p),
            // The start of what was copied, up to what no address has.
            (NAME, Key::Ctrl('v')) => for c in self.clipboard.trim_start().chars() { if !s.letter(c) { break; } },
            (NAME | FIND | ADD, _) => return Redraw::None,
            (NEARBY, Key::Enter) => { let i = s.near; self.printers_add_near(i, p); }
            (NEARBY, _) => match step(s.near, s.search.found.len()) { Some(i) => s.near = i, None => return Redraw::None },
            (MAIN, Key::Delete) => self.printers_action(2, p),
            (MAIN, _) => match step(s.sel, s.rows.len()) { Some(i) => { s.sel = i; s.msg.clear(); } None => return Redraw::None },
            _ => return Redraw::None,
        }
        self.mark_content(App::Settings);
        Redraw::Full
    }
}
