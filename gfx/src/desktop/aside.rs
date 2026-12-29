//! `become` in the Terminal makes somebody else the person at this desktop. The program windows of the one before are set
//! aside then: nobody else sees what is in them or types into them. They come back with their person.
use super::*;

pub(super) struct Aside { who: String, scale: Scale, desk: u8, clients: Vec<Client>, wins: Vec<Win> }

impl Desktop {
    /// `was` was at this desktop until now, and `self.user` is. (All of it is drawn anew after this.)
    pub(super) fn swap_programs(&mut self, was: &str) {
        self.settle_motion_now();
        (self.press_client, self.drag, self.resize, self.lift) = (None, None, None, None);
        if let Some(id) = self.focus_client.take() { self.surface_events.push((id, SURF_EV_FOCUS, 0, 0)); }
        if !self.clients.is_empty() {
            let (mut theirs, rest) = core::mem::take(&mut self.wins).into_iter().partition::<Vec<Win>, _>(|w| matches!(w.app, App::Client(_)));
            self.wins = rest;
            for w in &mut theirs { (w.body, w.mask, w.shadow, w.shadow_key, w.dirty) = (None, Vec::new(), Vec::new(), (0, 0, false), true); }
            self.trace.push(format!("wm: {} program window(s) of {} set aside", theirs.len(), was));
            self.aside.push(Aside { who: was.into(), scale: self.scale, desk: self.desk, clients: core::mem::take(&mut self.clients), wins: theirs });
        }
        let Some(k) = self.aside.iter().position(|a| a.who == self.user) else { return };
        let a = self.aside.remove(k);
        self.trace.push(format!("wm: {} program window(s) of {} back", a.wins.len(), a.who));
        if a.scale != self.scale { for c in a.clients.iter().filter(|c| c.scaled) { self.surface_events.push((c.id, SURF_EV_SCALE, self.scale.percent() as i32, 0)); } }
        self.clients = a.clients;
        let mut theirs = a.wins;
        for w in &mut theirs {
            let min = if w.desk == a.desk { w.min } else { w.min_there };
            if w.desk == self.desk { w.min = min; } else { (w.min_there, w.min) = (min, true); }
        }
        // Behind the Terminal that `become` was typed in: what is typed next goes there still.
        self.wins.splice(0..0, theirs);
        self.wins.sort_by_key(|w| !w.min);
        self.windows_onto_screens();
    }

    /// The program of surface `id`, whose window is set aside, has ended.
    pub(super) fn aside_gone(&mut self, id: u32) {
        for a in &mut self.aside {
            let Some(k) = a.clients.iter().position(|c| c.id == id) else { continue };
            let c = a.clients.remove(k);
            a.wins.retain(|w| w.app != App::Client(c.slot));
            self.trace.push(format!("wm: app window gone while set aside (surface {})", id));
        }
        self.aside.retain(|a| !a.clients.is_empty());
    }

    /// The session ends: these programs hear that their windows are closed, as the others do.
    pub(super) fn aside_closed(&mut self) {
        for c in core::mem::take(&mut self.aside).into_iter().flat_map(|a| a.clients) { self.surface_events.push((c.id, SURF_EV_CLOSED, 0, 0)); }
    }

    /// Windows of programs, those that are set aside too: they share the numbers and the memory there is.
    pub(super) fn all_clients(&self) -> impl Iterator<Item = &Client> { self.clients.iter().chain(self.aside.iter().flat_map(|a| a.clients.iter())) }
}
