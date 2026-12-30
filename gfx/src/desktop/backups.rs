//! What is done in Settings > Backups (`crate::backups` has its layout and what it says).
use super::controls::{At, AGAIN, EVERY, MAIN, NAME};
use super::*;
use crate::backups::{self, Act, State, Work, PAGE};
use crate::provider::style;

/// How often a backup or a restore that goes on is asked how far it is, and otherwise whether a disk came or went.
const LOOK_MS: u64 = 400;
const REST_MS: u64 = 3_000;

/// What the service answered, as it is shown.
fn plain(lines: &[String]) -> String {
    let all: Vec<String> = lines.iter().map(|l| String::from(style::strip(l).trim().trim_start_matches("backup: "))).collect();
    all.join(" ")
}
fn failed(lines: &[String]) -> bool { lines.is_empty() || lines.iter().any(|l| l.starts_with(style::ERR)) }

impl Desktop {
    /// Settings goes to the page: as the system is now, and with nothing typed.
    pub(super) fn open_backups(&mut self, p: &mut dyn Provider) {
        self.settings.backups.forget();
        if self.settings.backups.work.is_none() { self.settings.backups.msg.clear(); }
        self.refresh_backups(p);
    }

    fn refresh_backups(&mut self, p: &mut dyn Provider) {
        let now = p.backup_state();
        let b = &mut self.settings.backups;
        // The chosen disk stays chosen wherever it is now. What was typed for another one is not for this.
        let was = b.chosen().map(|d| (d.at.clone(), d.has));
        let still = was.as_ref().and_then(|w| now.disks.iter().position(|d| (&d.at, d.has) == (&w.0, w.1)));
        if was.is_some() && still.is_none() { b.forget(); }
        // (Else the one that has some already is likely meant.)
        let first = now.disks.iter().position(|d| d.has).unwrap_or(0);
        (b.disk, b.now, b.vols) = (still.unwrap_or(first), now, p.volumes());
        let there = b.now.on && b.now.open && !b.now.disk.is_empty();
        let list = if there { p.backup("list") } else { Vec::new() };
        b.snaps = State::parse_list(&list.iter().map(|l| style::strip(l)).collect::<Vec<_>>());
        b.sel = b.sel.min(b.snaps.len().saturating_sub(1));
        b.look = if b.work.is_some() { 0 } else { self.now + REST_MS };
        if b.work.is_none() && there && failed(&list) { (b.msg, b.msg_ok) = (plain(&list), false); }
        self.trace.push(match (b.now.on, b.now.disks.len()) {
            (true, _) => format!("backups: {} snapshot(s) shown", b.snaps.len()),
            (_, n) => format!("backups: off, {} disk(s) to choose", n),
        });
        self.mark_content(App::Settings);
    }

    /// Asks the backup service for work. It goes on while the desktop does, which looks now and then how far it is.
    fn backup_do(&mut self, work: Work, lines: Vec<String>, p: &mut dyn Provider) {
        if lines.last().is_some_and(|l| l == "started") {
            let b = &mut self.settings.backups;
            (b.msg, b.msg_ok, b.look) = (String::from(if work == Work::Backup { tr("Backing up…") } else { tr("Restoring…") }), true, self.now + LOOK_MS);
            b.work = Some(work);
            self.mark_content(App::Settings);
        } else { self.backup_done(work, plain(&lines), p); }
    }

    pub(super) fn backup_tick(&mut self, now: u64, p: &mut dyn Provider) -> bool {
        if now < self.settings.backups.look { return false; }
        let b = &mut self.settings.backups;
        let Some(work) = b.work.clone() else {
            if !self.backups_seen() { return false; }
            self.settings.backups.look = now + REST_MS;
            if p.volumes() == self.settings.backups.vols { return false; }
            self.refresh_backups(p);
            return true;
        };
        b.look = now + LOOK_MS;
        let back = work == Work::Backup;
        let l = p.backup(if back { "work backup" } else { "work restore" });
        let msg = match l.first().and_then(|l| l.split_once(' ')) {
            Some((n, of)) if back => tf("Backing up: {} of {} files so far", &[&n, &of]),
            Some((n, of)) => tf("Restoring: {} of {} files", &[&n, &of]),
            None => {
                b.work = None;
                self.backup_done(work, l.get(1).cloned().unwrap_or_default(), p);
                return true;
            }
        };
        if msg == b.msg { return false; }
        b.msg = msg;
        self.mark_content(App::Settings);
        true
    }
    /// The page is looked at.
    fn backups_seen(&self) -> bool { self.settings.page == PAGE && self.locked.is_none() && self.idx(App::Settings).is_some_and(|i| !self.wins[i].min) }
    pub(super) fn backups_wake(&self) -> Option<u64> { let b = &self.settings.backups; (b.work.is_some() || self.backups_seen()).then_some(b.look) }

    /// It has ended: how, in the words of the service.
    fn backup_done(&mut self, work: Work, text: String, p: &mut dyn Provider) {
        let ok = match work {
            Work::Backup => {
                self.refresh_backups(p);
                let ok = text.contains(" files (") && !text.contains("failed");
                self.trace.push(format!("backups: back up now: {}", if ok { "done" } else { "failed" }));
                ok
            }
            Work::Restore { from, to } => {
                let ok = text.contains("restored to");
                self.trace.push(format!("backups: restore home from snapshot {}: {}", from, if ok { "done" } else { "failed" }));
                // Shown at once to whoever still looks at this page.
                if ok && self.backups_seen() && self.focused() == Some(App::Settings) { self.navigate(&to, p); self.ensure_open(App::Files, p); }
                ok
            }
        };
        let b = &mut self.settings.backups;
        (b.msg, b.msg_ok) = (text, ok);
        self.mark_content(App::Settings);
    }

    /// One of the buttons. Restoring brings the signed-in person's home folder as it is in the selected snapshot into a new
    /// folder inside it, then shows that folder in Files; nothing is overwritten.
    fn backups_act(&mut self, act: Act, p: &mut dyn Provider) {
        let b = &mut self.settings.backups;
        if !b.actions(self.admin).iter().any(|a| a.0 == act && a.2) { return; }
        match act {
            Act::Now => { let l = p.backup("now"); self.backup_do(Work::Backup, l, p); }
            Act::Restore => {
                let Some(sn) = b.snaps.get(b.sel).cloned() else { return };
                let stamp: String = sn.when.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else if c == ':' { '.' } else { '-' }).collect();
                let to = Self::join(&self.home, &format!("Restored-{}", stamp));
                let l = p.backup(&format!("restore {} {} to {}", self.home, sn.n, to));
                self.backup_do(Work::Restore { from: sn.n, to }, l, p);
            }
            Act::Off if !b.off => { b.off = true; (b.msg, b.msg_ok) = (String::from(tr("What is on the disk stays. Press again to turn them off.")), true); }
            Act::Off => {
                let l = p.backup("off");
                let bad = failed(&l);
                self.trace.push(format!("backups: turned off: {}", if bad { "failed" } else { "done" }));
                b.forget();
                (b.msg, b.msg_ok) = if bad { (plain(&l), false) } else { (String::new(), true) };
                if !bad { b.work = None; }
                self.refresh_backups(p);
            }
        }
        self.mark_content(App::Settings);
    }

    fn backups_every(&mut self, back: bool, p: &mut dyn Provider) {
        if !self.admin { return; }
        let to = self.settings.backups.next_every(back);
        let l = p.backup(&format!("every {}", to));
        self.trace.push(format!("backups: every {} minutes: {}", to, if failed(&l) { "failed" } else { "done" }));
        let b = &mut self.settings.backups;
        if failed(&l) { (b.msg, b.msg_ok) = (plain(&l), false); } else { b.now.every = to; b.msg.clear(); }
        self.mark_content(App::Settings);
    }

    /// Turns them on, to the chosen disk.
    fn backups_start(&mut self, p: &mut dyn Provider) {
        let b = &mut self.settings.backups;
        let Some(d) = b.chosen().filter(|_| b.asks(self.admin) && b.ready()) else { return };
        let l = p.backup_on(&d.at, &b.pass);
        b.forget();
        let bad = failed(&l);
        self.trace.push(format!("backups: turned on: {}", if bad { "failed" } else { "done" }));
        self.control_reset(App::Settings);
        self.refresh_backups(p);
        if !bad { return self.backup_do(Work::Backup, l, p); }
        let b = &mut self.settings.backups;
        (b.msg, b.msg_ok) = (plain(&l), false);
        if !b.now.on { self.backups_focus(NAME); }
    }

    fn backups_focus(&mut self, id: u8) { if let Some(i) = self.idx(App::Settings) { self.wins[i].at = At { id: Some(id), item: 0, ring: true }; } }

    pub(super) fn backups_click(&mut self, lx: f32, ly: f32, r: Rect, p: &mut dyn Provider) {
        let (w, h) = (r.w, r.h);
        let b = &mut self.settings.backups;
        if b.now.on {
            let act = b.actions(self.admin).into_iter().zip(backups::buttons(w)).find(|(_, r)| r.contains(lx, ly)).map(|(a, _)| a.0);
            // Something else was meant after all.
            if act != Some(Act::Off) && core::mem::take(&mut b.off) { b.msg.clear(); }
            if let Some(a) = act { self.backups_act(a, p); }
            else if backups::every_rect(w).contains(lx, ly) { self.backups_every(false, p); }
            else {
                let cap = backups::capacity(h);
                let at = backups::first(b.sel, cap);
                if let Some(i) = (0..cap).find(|&k| backups::row_rect(w, k).contains(lx, ly)).map(|k| at + k).filter(|&i| i < b.snaps.len()) {
                    b.sel = i;
                    self.trace.push(format!("backups: snapshot {}", b.snaps[i].n));
                }
            }
        } else if b.asks(self.admin) {
            let cap = backups::disk_capacity(h);
            let at = backups::first(b.disk, cap);
            let [one, two, go] = b.form(w, h);
            if let Some(i) = (0..cap).find(|&k| backups::disk_rect(w, k).contains(lx, ly)).map(|k| at + k).filter(|&i| i < b.now.disks.len()) { self.backups_choose(i); }
            else if one.contains(lx, ly) { self.backups_focus(NAME); }
            else if b.twice() && two.contains(lx, ly) { self.backups_focus(AGAIN); }
            else if go.contains(lx, ly) { self.backups_start(p); }
        }
        self.mark_content(App::Settings);
    }

    fn backups_choose(&mut self, i: usize) {
        let b = &mut self.settings.backups;
        if i == b.disk { return; }
        b.disk = i;
        b.forget();
        b.msg.clear();
        self.trace.push(format!("backups: disk {} of {}", i + 1, b.now.disks.len()));
    }

    /// A key on the page; `at` is the control the keyboard is on.
    pub(super) fn backups_key(&mut self, at: u8, k: Key, p: &mut dyn Provider) -> Redraw {
        let b = &mut self.settings.backups;
        let step = |at: usize, n: usize| -> Option<usize> {
            let last = n.checked_sub(1)?;
            Some(match k { Key::Up => at.saturating_sub(1), Key::Down => (at + 1).min(last), Key::Home => 0, Key::End => last, _ => return None })
        };
        match (at, k) {
            // (What was wrong with the last one has been read.)
            (NAME | AGAIN, Key::Char(c)) => { b.letter(at == AGAIN, c); b.msg.clear(); }
            (NAME | AGAIN, Key::Backspace) => { if at == AGAIN { b.again.pop(); } else { b.pass.pop(); } }
            (NAME | AGAIN, Key::Escape) if !b.pass.is_empty() || !b.again.is_empty() => { b.forget(); self.backups_focus(NAME); }
            // From the first to the second, and then it is done.
            (NAME, Key::Enter) if b.twice() && b.again.is_empty() => { if !b.pass.is_empty() { self.backups_focus(AGAIN); } }
            (NAME | AGAIN, Key::Enter) => self.backups_start(p),
            (EVERY, Key::Right | Key::Enter | Key::Char(' ')) => self.backups_every(false, p),
            (EVERY, Key::Left) => self.backups_every(true, p),
            (MAIN, Key::Enter) if b.now.on => self.backups_act(Act::Restore, p),
            (MAIN, Key::Enter) if b.asks(self.admin) => self.backups_focus(NAME),
            (MAIN, _) if b.now.on => match step(b.sel, b.snaps.len()) { Some(i) => b.sel = i, None => return Redraw::None },
            (MAIN, _) => match step(b.disk, b.now.disks.len()) { Some(i) => self.backups_choose(i), None => return Redraw::None },
            _ => return Redraw::None,
        }
        self.mark_content(App::Settings);
        Redraw::Full
    }
}
