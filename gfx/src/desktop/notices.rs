//! Notifications: each is shown for a few seconds under the bar (a toast), and kept in the notification centre, which opens from
//! the clock. One can have buttons that do something about it.
use super::*;
use crate::centre::{self, Note};
use crate::provider::Act;
use crate::sysabi::{SURF_EV_NOTICE, SURF_NOTE_BUTTON};
use crate::theme::tr;

/// The page of Settings with the printers.
const PRINTERS: usize = 8;

impl Desktop {
    /// Opens or closes the notification centre.
    pub(super) fn set_centre(&mut self, open: bool) {
        if open == self.centre.open { return; }
        self.centre.open = open;
        self.centre.at = None;
        // The panel shows every notification: a toast over it would hide its header.
        if open { self.centre.top = 0; self.centre.unread = 0; self.toast_gone(); }
        self.present_rect(centre::panel_extent(self.w as f32));
        self.dirty_region(Region::new(0, 0, self.w as u32, BAR_H as u32));
        self.trace.push(format!("centre: {} ({} notification(s), do not disturb {})", if open { "open" } else { "closed" }, self.centre.notes.len(), if self.centre.dnd { "on" } else { "off" }));
    }

    /// Super+N, or the menu: opens the notification centre with the keyboard in it, or closes it when it is there.
    pub(super) fn centre_keys(&mut self) {
        if self.centre.at.is_some() { self.set_centre(false); return; }
        self.set_centre(true);
        self.centre.go(if self.centre.notes.is_empty() { 0 } else { centre::CONTROLS });
    }

    /// A key while the keyboard is in the notification centre. None: it is for what is under it.
    pub(super) fn centre_key(&mut self, k: Key, p: &mut dyn Provider) -> Option<Redraw> {
        let at = self.centre.at.filter(|_| self.centre.open)?;
        let k = self.over_key(k);
        let to = match k {
            Key::Escape | Key::Notifications => { self.set_centre(false); return Some(Redraw::Full); }
            // Tab goes around, as in every window; the arrows stop at the ends.
            Key::Tab if at + 1 == self.centre.stops() => 0,
            Key::BackTab if at == 0 => usize::MAX,
            // Along the buttons of one notification, before the next.
            Key::Right | Key::Left if self.centre.go_beside(if k == Key::Right { 1 } else { -1 }) => { self.show_centre(); return Some(Redraw::Full); }
            Key::Down | Key::Right | Key::Tab => at + 1,
            Key::Up | Key::Left | Key::BackTab => at.saturating_sub(1),
            Key::PageDown => at + centre::PANEL_ROWS,
            Key::PageUp => at.saturating_sub(centre::PANEL_ROWS),
            Key::Home => 0,
            Key::End => usize::MAX,
            Key::Enter | Key::Char(' ') => {
                match at {
                    0 => { let on = !self.centre.dnd; self.set_dnd(on); }
                    1 => self.centre_clear(),
                    n => if let Some(n) = self.centre.notes.get(n - centre::CONTROLS) { let (key, which) = (n.key, (!n.acts.is_empty()).then_some(self.centre.pick)); self.do_about(key, which, p); },
                }
                return Some(Redraw::Full);
            }
            // Something else is asked for: the panel goes, and it is done.
            Key::ToggleFind | Key::FocusShelf | Key::FocusMenus | Key::ContextMenu | Key::TaskManager | Key::CycleWindow(_) | Key::Lock | Key::Place(_) | Key::Display(_) | Key::Desk(_) | Key::MoveWindow | Key::SizeWindow => { self.set_centre(false); return None; }
            _ => return Some(Redraw::None),
        };
        self.centre.go(to);
        self.present_rect(centre::panel_extent(self.w as f32));
        Some(Redraw::Full)
    }

    pub(super) fn centre_clear(&mut self) {
        self.centre.clear();
        if self.centre.at.is_some() { self.centre.go(0); }
        self.present_rect(centre::panel_extent(self.w as f32));
        self.trace.push(String::from("centre: cleared"));
    }

    pub(super) fn set_dnd(&mut self, on: bool) {
        self.centre.dnd = on;
        if self.centre.open { self.present_rect(centre::panel_extent(self.w as f32)); }
        self.trace.push(format!("centre: do not disturb {}", if on { "on" } else { "off" }));
    }

    /// Starts a program again from its notification (it stopped): as `run` would from the Terminal.
    pub(super) fn reopen(&mut self, prog: &str, p: &mut dyn Provider) {
        self.trace.push(format!("centre: reopen {}", prog));
        let r = p.run(&format!("run {}", prog));
        for l in r.lines { self.term.push(l); }
        for e in r.effects { self.apply(e, p); }
        self.mark(App::Terminal);
    }

    /// A press inside the open notification centre.
    pub(super) fn centre_click(&mut self, x: f32, y: f32, p: &mut dyn Provider) {
        let w = self.w as f32;
        if centre::dnd_rect(w).contains(x, y) { let on = !self.centre.dnd; self.set_dnd(on); return; }
        if centre::clear_rect(w).contains(x, y) { self.centre_clear(); return; }
        for slot in 0..centre::PANEL_ROWS {
            let r = centre::row_rect(w, slot);
            let Some(n) = self.centre.notes.get(self.centre.top + slot).filter(|_| r.contains(x, y)) else { continue };
            let (key, which) = (n.key, centre::button_at(r, &n.labels(), x, y));
            self.do_about(key, which, p);
            return;
        }
    }

    /// A press on the toast: one of its buttons, or itself.
    pub(super) fn toast_press(&mut self, x: f32, y: f32, p: &mut dyn Provider) -> bool {
        let Some(t) = &self.toast else { return false };
        let r = lock::toast_rect(self.w as f32, t);
        if !r.contains(x, y) { return false; }
        let (key, which) = (t.key, centre::button_at(r, &t.labels(), x, y));
        self.toast_gone();
        self.do_about(key, which, p);
        true
    }
    pub(super) fn toast_gone(&mut self) { if self.toast.take().is_some() { self.toast_damage(); } }

    /// Does what button `which` of notification `key` says; without one, goes to the program that it is from. It is over then.
    pub(super) fn do_about(&mut self, key: u64, which: Option<usize>, p: &mut dyn Provider) {
        if self.locked.is_some() { return; }
        let Some(i) = self.centre.find(key) else { return };
        let n = &self.centre.notes[i];
        let act = which.and_then(|k| n.acts.get(k)).cloned();
        let from = n.from.filter(|f| self.clients.iter().any(|c| c.id == f.0));
        if act.is_none() && from.is_none() { return; }
        self.centre.remove(i);
        if self.toast.as_ref().is_some_and(|t| t.key == key) { self.toast_gone(); }
        if matches!(act, Some(Act::Tell { .. })) { self.show_centre(); } else { self.set_centre(false); }
        let Some(act) = act else {
            let (id, number) = from.unwrap_or_default();
            let Some(slot) = self.clients.iter().find(|c| c.id == id).map(|c| c.slot) else { return };
            self.trace.push(format!("notification: to the window of surface {}", id));
            self.ensure_open(App::Client(slot), p);
            if number != 0 { self.surface_events.push((id, SURF_EV_NOTICE, number as i32, -1)); }
            return;
        };
        self.trace.push(format!("notification: button {}", which.unwrap_or(0) + 1));
        match act {
            Act::Reopen(prog) => self.reopen(&prog, p),
            Act::Open(path) => { self.make_way(p); self.open_path(&path, p); }
            Act::Show(path) => { self.make_way(p); self.show_path(&path, p); }
            Act::Printers => { self.make_way(p); self.ensure_open(App::Settings, p); self.settings_page(PRINTERS, p); }
            Act::Software => { self.make_way(p); self.ensure_open(App::Software, p); }
            Act::SignOut => self.sign_out(p),
            // The program is told, and its window stays where it is.
            Act::Tell { id, number, button, .. } => self.surface_events.push((id, SURF_EV_NOTICE, number as i32, button as i32)),
        }
    }

    /// Files, in the folder of this file or folder, with it chosen.
    fn show_path(&mut self, path: &str, p: &mut dyn Provider) {
        if p.is_dir(path).is_none() { self.gone_meanwhile(path); return; }
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        self.navigate(if dir.is_empty() { "/" } else { dir }, p);
        self.ensure_open(App::Files, p);
        self.files_again(&[String::from(name)], p);
    }
    pub(super) fn gone_meanwhile(&mut self, path: &str) { self.notify(tr("It is not there any more"), path.rsplit('/').next().unwrap_or(path), true); }

    /// A notification from the program of surface `id` (ABI 1.22): `title\nbody`, shown with its window's
    /// title. Not while the screen is locked (what it says would show on the lock screen).
    pub fn surface_notify(&mut self, id: u32, text: &str) -> String {
        let (title, body) = text.split_once('\n').unwrap_or((text, ""));
        self.surface_notice(id, 0, false, title, body, &[])
    }

    /// The same with a number of the program's own, which it can be replaced or taken back by, and with buttons (ABI 1.39): the
    /// lines of `text` are the title, the body and the buttons' words. Without any text, the one with that number is taken back.
    pub fn surface_notify_act(&mut self, id: u32, number: u32, quiet: bool, text: &str) -> String {
        if text.is_empty() {
            let mine = |n: &Note| number != 0 && n.from == Some((id, number));
            let there = self.centre.notes.iter().position(mine);
            if let Some(n) = there.and_then(|i| self.centre.remove(i)) {
                if self.toast.as_ref().is_some_and(|t| t.key == n.key) { self.toast_gone(); }
                self.show_centre();
                self.trace.push(format!("notify: surface {} took one back", id));
            }
            return String::from(if there.is_some() { "ok" } else { "ok gone" });
        }
        let mut l = text.split('\n');
        let (title, body) = (l.next().unwrap_or(""), l.next().unwrap_or(""));
        let labels: Vec<&str> = l.collect();
        let ok = |w: &&str| !w.trim().is_empty() && w.chars().count() <= SURF_NOTE_BUTTON && !w.contains(char::is_control);
        if labels.len() > centre::ACTS_MAX || !labels.iter().all(ok) || number == 0 && !labels.is_empty() {
            return err(Errno::Inval, "a title, a body and up to two buttons of 1 to 16 characters, each on a line of its own; with buttons, a number too");
        }
        self.surface_notice(id, number, quiet, title, body, &labels)
    }

    fn surface_notice(&mut self, id: u32, number: u32, quiet: bool, title: &str, body: &str, labels: &[&str]) -> String {
        let Some(win) = self.client_title(id) else { return err(Errno::NoEnt, "no such surface") };
        if self.locked.is_some() { return err(Errno::Again, "the screen is locked"); }
        // One with the same number says what is so now.
        if number != 0 { if let Some(i) = self.centre.notes.iter().position(|n| n.from == Some((id, number))) { self.centre.remove(i); } }
        let acts = labels.iter().enumerate().map(|(k, l)| Act::Tell { id, number, button: k as u8, label: String::from(*l) }).collect();
        let bytes = title.len() + body.len() + !body.is_empty() as usize;
        let title = if title.is_empty() { win.clone() } else { format!("{} \u{b7} {}", win, title) };
        self.tell(Note { title, body: String::from(body), acts, from: Some((id, number)), ..Note::default() }, quiet);
        self.trace.push(format!("notify: from app window \"{}\" ({} bytes{})", win, bytes, if labels.is_empty() { String::new() } else { format!(", {} button(s)", labels.len()) }));
        String::from("ok")
    }

    /// The window of surface `id` is gone: what its program said stays, but nobody is there to hear of a button.
    pub(super) fn notices_of_gone(&mut self, id: u32) {
        for n in self.centre.notes.iter_mut().filter(|n| n.from.is_some_and(|f| f.0 == id)) {
            (n.from, n.acts) = (None, Vec::new());
            if let Some(t) = self.toast.as_mut().filter(|t| t.key == n.key && !t.acts.is_empty()) { t.acts.clear(); }
        }
        self.toast_damage();
        self.show_centre();
    }

    /// What shows of the centre is drawn again: the panel, and the dot on the bar.
    fn show_centre(&mut self) {
        if self.centre.open { self.present_rect(centre::panel_extent(self.w as f32)); }
        self.dirty_region(Region::new(0, 0, self.w as u32, BAR_H as u32));
    }

    /// The screen area a toast covers: its rectangle with its shadow and the edge of its glass.
    pub(super) fn toast_extent(&self) -> Region { self.on_screen(lock::toast_extent(self.w as f32)) }

    /// Draws the toast, if there is one: on the primary output, also while it slides in from the edge.
    pub(super) fn draw_toast(&mut self) {
        let dx = self.toast_dx();
        self.toast_at = dx;
        if let Some(t) = &self.toast { lock::toast(&mut self.comp.back, &mut self.fonts, t, self.accent, dx, self.w); }
    }

    /// A toast appeared or went away: only its area is presented again (it is drawn over `under`, which stays).
    pub(super) fn toast_damage(&mut self) {
        let r = self.toast_extent();
        self.comp.present(r);
    }

    /// Shows a toast for a few seconds (and keeps it in the notification centre).
    pub fn notify(&mut self, title: &str, body: &str, warn: bool) { self.notify_with(title, body, warn, Vec::new()) }

    /// `notify` with buttons that do something about it.
    pub fn notify_with(&mut self, title: &str, body: &str, warn: bool, acts: Vec<Act>) {
        self.tell(Note { title: String::from(title), body: String::from(body), warn, acts, ..Note::default() }, false);
    }

    /// What the system itself has to say, told in English: shown in the language that was chosen, as far as it is known there.
    pub(super) fn news(&mut self, title: &str, body: &str, warn: bool, acts: Vec<Act>) {
        let l = crate::theme::locale();
        self.notify_with(&intl::news::say(&l, title), &intl::news::under(&l, title, body), warn, acts);
    }

    /// One without a sound: it answers what the person did just now.
    pub(super) fn hint(&mut self, title: &str, body: &str) { self.tell(Note { title: String::from(title), body: String::from(body), ..Note::default() }, true); }

    /// `quiet`: without the sound (its program makes one of its own).
    fn tell(&mut self, mut n: Note, quiet: bool) {
        n.at = String::from(self.clock.rsplit(' ').next().unwrap_or(""));
        self.noted += 1;
        n.key = self.noted;
        n.acts.truncate(centre::ACTS_MAX);
        // Behind the sign-in screen only warnings are shown (anything else would be read by whoever is at the
        // screen), and nothing can be done about them; the rest waits in the notification centre.
        let acts = if self.locked.is_some() { Vec::new() } else { n.acts.iter().map(|a| String::from(a.label())).collect() };
        let t = Toast { title: n.title.clone(), body: n.body.clone(), warn: n.warn, since: 0, until: NEVER, key: n.key, acts };
        let show = self.centre.push(n);
        self.show_centre();
        if !show || (self.locked.is_some() && !t.warn) {
            self.trace.push(format!("toast: kept quiet ({}): {}", if show { "screen locked" } else { "do not disturb" }, t.title));
            return;
        }
        self.toast_damage();
        self.trace.push(format!("toast: {}: {}", t.title, t.body));
        if !t.acts.is_empty() { self.trace.push(format!("toast: {} button(s)", t.acts.len())); }
        // The clock starts at the next tick (`since` 0), which the desktop asks for at once (`next_wake`): the
        // desktop's own time is only as fresh as its last tick.
        self.toast = Some(t);
        if !quiet { self.ring_once(); }
    }

    /// The toast stays while the pointer is on it, and goes when its time is over. True if it went.
    pub(super) fn toast_tick(&mut self) -> bool {
        let (now, (x, y), w) = (self.now, self.over_at(), self.w as f32);
        let Some(t) = self.toast.as_mut().filter(|t| t.since != 0) else { return false };
        if now + TOAST_SPRING_MS >= t.until && self.locked.is_none() && lock::toast_rect(w, t).contains(x, y) { t.until = now + 2 * TOAST_SPRING_MS + 500; }
        if now < t.until { return false; }
        self.toast_gone();
        true
    }

    /// The commands `notifications sound on|off` and `notifications press <n> [<button>]`.
    pub(super) fn notices_press(&mut self, n: &str, button: &str, p: &mut dyn Provider) -> Result<(), &'static str> {
        let (Ok(n), Ok(b)) = (n.parse::<usize>(), button.parse::<usize>()) else { return Err("the numbers of a notification and of its button") };
        let Some(note) = n.checked_sub(1).and_then(|i| self.centre.notes.get(i)) else { return Err("there is no such notification") };
        if b == 0 || b > note.acts.len() { return Err("it has no such button"); }
        let key = note.key;
        self.do_about(key, Some(b - 1), p);
        Ok(())
    }

    /// How far right of its place the toast is drawn: it slides in when it appears and out before it goes.
    pub(super) fn toast_dx(&self) -> f32 { self.toast.as_ref().map_or(0.0, |t| self.toast_offset(t)) }

    pub(super) fn toast_offset(&self, t: &Toast) -> f32 {
        let away = lock::TOAST_W + 2.0 * WINDOW_MARGIN;
        if !self.fx.animations || self.access.reduce_motion { return 0.0; }
        if t.since == 0 { return away; }
        let phase = self.now.saturating_sub(t.since).min(t.until.saturating_sub(self.now));
        if phase >= TOAST_SPRING_MS { return 0.0; }
        let mut spring = icons::StatusSpring::new(1.0);
        spring.advance_profile(0.0, phase, true, icons::MotionProfile::Gentle);
        libm::roundf(away * spring.value.clamp(0.0, 1.0))
    }

    pub(super) fn toast_animating(&self) -> bool {
        self.fx.animations && !self.access.reduce_motion && self.toast.as_ref().is_some_and(|t| t.since == 0 || self.now.saturating_sub(t.since) < TOAST_SPRING_MS || t.until.saturating_sub(self.now) <= TOAST_SPRING_MS)
    }
}
