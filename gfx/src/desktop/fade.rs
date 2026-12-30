//! Menus, panels and notes come and go softly, and so does the picture when another desktop shows or it turns dark. What is
//! new is there at once, for the pointer, the keyboard and the screen reader; for a moment the part of the screen it is on
//! still shows some of what was there in the last frame, less and less of it.
//!
//! A panel also comes a short way to its place: from the bar, the quick look from below.
//!
//! It is found out here, before each frame, by comparing what shows over the windows with the frame before. So whatever
//! opens or closes a panel need not know of it. It is for the same computers as windows that move (`motion`). Questions that
//! give rights never fade, nothing fades over them, and nothing of one person's screen is left when another one's comes.

use super::*;

/// What can appear and go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Over { Menu, Wifi, Notifications, Volume, Find, Keys, Look, Print, Question, Note, Desk(u8), Dark(bool) }
impl Over {
    /// How long it takes, in milliseconds, until all of it shows or nothing any more.
    fn fades(self, appears: bool) -> u64 {
        match self { Over::Desk(_) | Over::Dark(_) => 180, Over::Menu if appears => 70, _ if appears => 110, _ => 130 }
    }
    /// How many points above its place it begins (below, if that is less than 0).
    fn above(self) -> i32 {
        match self { Over::Wifi | Over::Notifications | Over::Volume => 12, Over::Find | Over::Keys | Over::Print | Over::Question => 16, Over::Look => -16, _ => 0 }
    }
    /// How long it takes to appear or to go, in milliseconds, with its way.
    fn lasts(self, appears: bool) -> u64 { if appears && self.above() != 0 { 240 } else { self.fades(appears) } }
    fn word(self) -> &'static str {
        match self {
            Over::Menu => "a menu", Over::Wifi => "the wifi panel", Over::Notifications => "the notifications", Over::Volume => "the volume panel", Over::Find => "find", Over::Keys => "the list of keys",
            Over::Look => "the quick look", Over::Print => "the print sheet", Over::Question => "a question of files", Over::Note => "a note", Over::Desk(_) => "the desktop", Over::Dark(_) => "light and dark",
        }
    }
}

/// The pictures of what was there take no more than this, all together: on larger screens a whole one changes at once.
const ROOM: usize = 12 << 20;

struct Fade {
    what: Over,
    appears: bool,
    /// Its place, and the pixels that were there.
    r: Region,
    px: (usize, usize, usize, usize),
    old: Vec<u32>,
    /// When it began (0: it does with the next tick), and in how many frames it has been.
    since: u64,
    frames: u32,
}

#[derive(Default)]
pub(super) struct Fades { shown: Vec<(Over, Region)>, run: Vec<Fade>, /** Whose screen the last frame was. */ who: String, cut: bool }

impl Fades {
    pub(super) fn on(&self) -> bool { !self.run.is_empty() }
    /// What the next frame shows has nothing to do with the last one.
    pub(super) fn cut(&mut self) { self.run.clear(); self.cut = true; }
}

/// `t` of 256 parts of `new`, the rest of `old`.
fn between(old: u32, new: u32, t: u32) -> u32 {
    let part = |m: u32| (((old & m) as u64 * (256 - t) as u64 + (new & m) as u64 * t as u64) >> 8) as u32 & m;
    part(0x00FF_00FF) | part(0x0000_FF00)
}

/// How much of the new picture shows `age` ms after it began, of 256 parts: fast at first.
fn so_far(age: u64, lasts: u64) -> u32 {
    let left = 1.0 - (age as f32 / lasts as f32).min(1.0);
    256 - libm::roundf(left * left * 256.0) as u32
}

impl Desktop {
    /// What lies over the windows and comes and goes, each with its place, and what the whole screen depends on.
    fn overs(&self) -> Vec<(Over, Region)> {
        let (w, h) = (self.w as f32, self.h as f32);
        let mut v = vec![(Over::Desk(self.desk as u8), Region::new(0, 0, self.w as u32, self.h as u32)), (Over::Dark(self.dark), Region::new(0, 0, self.w as u32, self.h as u32))];
        let mut add = |there: bool, what: Over, r: Region| if there { v.push((what, r)) };
        if let Some(m) = &self.menu { add(true, Over::Menu, self.anywhere(m.extent())); }
        add(self.wifi.is_some(), Over::Wifi, self.on_screen(wifimenu::panel_extent(w)));
        add(self.centre.open, Over::Notifications, self.on_screen(centre::panel_extent(w)));
        add(self.sound.open, Over::Volume, self.on_screen(crate::volume::panel_extent(w)));
        add(self.find_open, Over::Find, self.on_screen(Self::find_extent(w)));
        add(self.key_list.is_some(), Over::Keys, self.on_screen(crate::menubar::keys_extent(w, h)));
        if let Some(r) = self.glance_on() { add(true, Over::Look, r); }
        add(self.sheet.is_some(), Over::Print, self.on_screen(printsheet::extent(w, h)));
        add(self.asking.is_some(), Over::Question, self.on_screen(crate::filesheet::extent(w, h)));
        let note = self.sound_there().or_else(|| self.typing_there()).or_else(|| self.desk_told.map(|_| self.desk_panel()));
        if let Some(r) = note { add(true, Over::Note, self.on_screen(r)); }
        v
    }

    /// Before a frame is drawn, while `back` still has the last one: what appeared or went since begins to fade, what is done ends.
    pub(super) fn settle_fades(&mut self) {
        let now = if self.locked.is_some() { Vec::new() } else { self.overs() };
        let was = core::mem::replace(&mut self.fades.shown, now);
        let cut = core::mem::take(&mut self.fades.cut) || self.fades.who != self.user;
        if cut { self.fades.who = self.user.clone(); }
        let none = cut || was.is_empty() || !self.moves_windows() || self.prompt.is_some() || self.elevate.is_some() || self.floats() || self.shots.waits() || self.saved_at.is_none();
        if none {
            for f in core::mem::take(&mut self.fades.run) { self.comp.present(f.r); }
            return;
        }
        let there = |list: &[(Over, Region)], what: Over| list.iter().any(|o| o.0 == what);
        let changed: Vec<(Over, Region, bool)> = was.iter().filter(|o| !there(&self.fades.shown, o.0)).map(|o| (o.0, o.1, false))
            .chain(self.fades.shown.iter().filter(|o| !there(&was, o.0)).map(|o| (o.0, o.1, true))).collect();
        for (what, r, appears) in changed {
            // (Another desktop is one that went and one that came, in the same place.)
            if matches!(what, Over::Desk(_) | Over::Dark(_)) && !appears || r.is_empty() { continue; }
            // (What still faded in this very place is in the picture of it. Elsewhere it goes on.)
            self.fades.run.retain(|f| f.r != r);
            self.comp.present(r);
            if let Some(f) = self.fade(what, r, appears) { self.fades.run.push(f); }
        }
        let at = self.now;
        let mut said = Vec::new();
        for f in &self.fades.run { self.comp.present(f.r); }
        self.fades.run.retain_mut(|f| {
            f.frames += 1;
            let done = f.since != 0 && at.saturating_sub(f.since) >= f.what.lasts(f.appears);
            if done { said.push(format!("desk: {} {} in {} step(s)", f.what.word(), if f.appears { "appeared" } else { "went" }, f.frames)); }
            !done
        });
        self.trace.append(&mut said);
    }

    /// The pixels of `r` as they are on the screen, without the pointer. None: there is no room for them.
    fn fade(&self, what: Over, r: Region, appears: bool) -> Option<Fade> {
        let back = &self.comp.back;
        let px = back.touched((r.x0 as usize, r.y0 as usize, r.x1 as usize, r.y1 as usize));
        let (w, h) = (px.2 - px.0, px.3 - px.1);
        let used: usize = self.fades.run.iter().map(|f| f.old.len()).sum();
        if (used + w * h) * 4 > ROOM { return None; }
        let mut old = Vec::with_capacity(w * h);
        for y in px.1..px.3 { old.extend_from_slice(&back.px[y * back.pw + px.0..y * back.pw + px.2]); }
        let (ox, oy) = self.saved_at?;
        let side = self.sprite.w;
        for (i, &under) in self.saved.iter().enumerate() {
            let (x, y) = (ox + (i % side) as i32 - px.0 as i32, oy + (i / side) as i32 - px.1 as i32);
            if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h { old[y as usize * w + x as usize] = under; }
        }
        Some(Fade { what, appears, r, px, old, since: 0, frames: 0 })
    }

    /// Draws a panel: on its way to its place, if it has just come.
    pub(super) fn coming(&mut self, what: Over, draw: impl FnOnce(&mut Desktop)) {
        let way = self.fades.run.iter().find(|f| f.appears && f.what == what).map(|f| {
            let age = if f.since == 0 { FRAME_MS } else { self.now.saturating_sub(f.since) };
            let far = self.scale.px(what.above().unsigned_abs() as usize) as f32 * (1.0 - icons::settle_motion(age as f32 / what.lasts(true) as f32));
            // (The bar is in front of what comes from there.)
            let (x0, y0, x1, y1) = f.px;
            ((x0, y0.max(self.scale.px(BAR_H as usize + 1)), x1, y1), libm::roundf(far) as i32 * what.above().signum())
        });
        let lifted = way.filter(|w| w.1 != 0).map(|(area, by)| self.comp.back.lift(area, by));
        draw(self);
        if let Some(l) = lifted { self.comp.back.land(l); }
    }

    /// Over all that was drawn, but for the pointer: what is left of the pictures from before.
    pub(super) fn draw_fades(&mut self) {
        let (now, back) = (self.now, &mut self.comp.back);
        for f in &self.fades.run {
            let age = if f.since == 0 { FRAME_MS } else { now.saturating_sub(f.since) };
            let t = so_far(age, f.what.fades(f.appears));
            if t == 256 { continue; }
            let (x0, y0, x1, y1) = f.px;
            for (row, y) in f.old.chunks_exact((x1 - x0).max(1)).zip(y0..y1) {
                let at = y * back.pw;
                for (new, &old) in back.px[at + x0..at + x1].iter_mut().zip(row) { if *new != old { *new = between(old, *new, t); } }
            }
        }
    }

    /// The next frame is due with every tick while something fades.
    pub(super) fn fade_tick(&mut self) -> bool {
        let at = self.now.saturating_sub(2 * FRAME_MS).max(1);
        for f in &mut self.fades.run { if f.since == 0 { f.since = at; } self.comp.present(f.r); }
        self.fades.on()
    }
    pub(super) fn fade_wake(&self) -> Option<u64> { self.fades.run.iter().map(|f| if f.since == 0 { 0 } else { self.now + FRAME_MS }).min() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_begins_with_the_old_and_ends_with_the_new() {
        for (old, new) in [(0x00FF_FFFF, 0), (0x0012_3456, 0x00FE_DCBA), (0x0000_00FF, 0x00FF_0000)] {
            assert_eq!((between(old, new, 0), between(old, new, 256)), (old, new));
            // Each colour goes one way, and none runs into its neighbour.
            for shift in [0, 8, 16] {
                let c = |v: u32| (v >> shift & 255) as i32;
                let all: Vec<i32> = (0..=256).map(|t| c(between(old, new, t))).collect();
                assert!(all.windows(2).all(|w| (w[1] - w[0]) * (c(new) - c(old)).signum() >= 0 && (w[1] - w[0]).abs() <= 1), "{all:?}");
            }
        }
        assert_eq!((so_far(0, 100), so_far(100, 100), so_far(999, 100)), (0, 256, 256));
        assert!((0..100).all(|a| so_far(a, 100) <= so_far(a + 1, 100)));
    }
}
