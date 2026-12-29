//! What the pointer does with the shelf while the button is held. An icon is taken to another place, onto what is kept or off it,
//! and the shelf shows all the time what letting go would make of it. Files are let go on what opens them. And what is held
//! rests on an open app: its window comes to the front, to be let go in there. Also the light under a program that starts.
use super::*;
use super::shelf::KEPT_MOST;
use crate::icons::Sign;

/// An item of the shelf with the button down on it.
pub(super) struct Held {
    pub it: ShelfItem,
    /// Where the button went down, and where the pointer is now.
    from: (i32, i32),
    at: (i32, i32),
    /// From the middle of the icon to the pointer, and how large the icon is.
    grab: (f32, f32),
    side: f32,
    pub moved: bool,
    /// What was kept: Escape brings it back.
    before: Vec<ShelfItem>,
}

/// How far beside or over the shelf an icon is off it.
const OFF: f32 = 48.0;
/// Room for the shadow of the icon in the pointer's hand.
const AROUND: f32 = 14.0;
/// So long what is held rests on an icon until its window comes.
const REST_MS: u64 = 700;
/// Files a program is given at once; it has a window for each.
const FILES_MOST: usize = 8;
/// A program that has no window by then has none, or did not start.
const START_MS: u64 = 12_000;
/// The light under it goes from dark to bright and back in 2 * STEPS steps.
const STEP_MS: u64 = 100;
const STEPS: u64 = 6;

impl Desktop {
    // ------------------------------------------------------------ an icon in the hand

    pub(super) fn shelf_press(&mut self, it: ShelfItem) -> Redraw {
        let place = self.shelf_place();
        let (x, y) = self.over_at();
        let grab = (place.middle_of(it).map_or(0.0, |m| x - m), y - place.y - chrome::SHELF_MID);
        self.shelf.held = Some(Held { it, from: self.cursor, at: self.cursor, grab: (if self.locale.rtl { -grab.0 } else { grab.0 }, grab.1), side: place.icon, moved: false, before: self.shelf.kept.clone() });
        self.dirty_shelf();
        Redraw::Full
    }

    /// The middle of the icon in the hand, on the screen.
    fn held_at(h: &Held) -> (f32, f32) { (h.at.0 as f32 - h.grab.0, h.at.1 as f32 - h.grab.1) }
    /// Its pixels are to be presented again.
    fn held_shows(&mut self) {
        let Some(h) = self.shelf.held.as_ref().filter(|h| h.moved) else { return };
        let ((x, y), r) = (Self::held_at(h), h.side * 0.5 + AROUND);
        self.present_anywhere(Rect::new(x - r, y - r, r * 2.0, r * 2.0));
    }
    pub(super) fn draw_held(&mut self) {
        let Some(h) = self.shelf.held.as_ref().filter(|h| h.moved) else { return };
        let ((x, y), side) = (Self::held_at(h), h.side);
        let r = side * 0.5 + AROUND;
        let sign = self.item_sign(h.it);
        let clip = self.comp.back.clip();
        for (c, (dx, dy)) in self.on_outputs((x - r) as i32, (y - r) as i32, (x + r) as i32 + 1, (y + r) as i32 + 1) {
            self.comp.back.set_clip(Some(c));
            sign.draw(&mut self.comp.back, &mut self.fonts, x + dx as f32, y + dy as f32, side);
        }
        self.comp.back.set_clip(Some(clip));
    }

    /// The pointer moved with an icon in the hand: the shelf is as it would be with the icon let go here.
    pub(super) fn shelf_carry(&mut self) -> Redraw {
        let Some(h) = &self.shelf.held else { return Redraw::Cursor };
        let it = h.it;
        if !h.moved {
            // (The public folder is always the last.)
            if !self.far(h.from.0, h.from.1) || it == ShelfItem::Public { return Redraw::Cursor; }
            let word = self.shelf_word(it);
            self.trace.push(format!("drag: {} on the shelf", word));
            if let Some(h) = &mut self.shelf.held { h.moved = true; }
            self.shelf_over = None;
        }
        self.held_shows();
        let to = self.cursor;
        if let Some(h) = &mut self.shelf.held { h.at = to; }
        self.held_shows();
        self.shelf_try(it);
        let (was, is) = (self.shelf.held.as_ref().is_some_and(|h| h.before.contains(&it)), self.shelf.kept.contains(&it));
        if was && !is {
            let side = self.shelf.held.as_ref().map_or(0.0, |h| h.side);
            let (x, y) = self.shelf.held.as_ref().map(Self::held_at).unwrap_or_default();
            self.show_label(crate::theme::tr("Remove from the Shelf"));
            self.label_under(x, y + side * 0.5 + 8.0);
        } else { self.label_goes(); }
        self.dirty_shelf();
        Redraw::Full
    }
    /// Puts the item in the hand where the pointer has it: among what is kept, or not there.
    fn shelf_try(&mut self, it: ShelfItem) {
        let Some(h) = &self.shelf.held else { return };
        let ((x, y), was) = (Self::held_at(h), h.before.contains(&it));
        let x = self.over_x(x);
        if matches!(it, ShelfItem::Window(_)) || !was && self.shelf.kept.len() - usize::from(self.shelf.kept.contains(&it)) >= KEPT_MOST { return; }
        // (With one more or one less the rest moves by half an icon: then what is nearest may be another.)
        for _ in 0..3 {
            let place = self.shelf_place();
            let off = y < place.y - OFF + chrome::SHELF_MID || y > self.h as f32 + OFF || x < place.x - OFF || x > place.x + place.w + OFF;
            let near = place.items().iter().min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs())).map(|i| i.0);
            if !off && near == Some(it) { return; }
            let to = near.filter(|_| !off).and_then(|n| self.shelf.kept.iter().position(|k| *k == n));
            self.shelf.kept.retain(|k| *k != it);
            match to {
                Some(k) => self.shelf.kept.insert(k.min(self.shelf.kept.len()), it),
                // Beside what is only open, or the public folder: the last of what is kept, if it is kept.
                None if was && !off => self.shelf.kept.push(it),
                None => {}
            }
            if to.is_none() { return; }
        }
    }

    /// The button was let go with one of the shelf's icons under it: a click, or the icon stays where it is now.
    pub(super) fn shelf_release(&mut self, p: &mut dyn Provider) -> Option<Redraw> {
        self.held_shows();
        let h = self.shelf.held.take()?;
        self.dirty_shelf();
        if !h.moved {
            // (The public folder can't be taken along: let go somewhere else, it was no click.)
            if !self.far(h.from.0, h.from.1) || self.shelf_under() == Some(h.it) { self.shelf_click(h.it, p); }
            return Some(Redraw::Full);
        }
        self.label_goes();
        let (x, y) = Self::held_at(&h);
        self.shelf_let_go(h.it, self.over_x(x), y, h.side);
        if self.shelf.kept != h.before { self.shelf_store(p); } else { self.trace.push(String::from("shelf: as it was")); }
        Some(Redraw::Full)
    }
    /// It ends without that. False: nothing was in the hand.
    pub(super) fn shelf_gives_up(&mut self) -> bool {
        self.held_shows();
        let Some(h) = self.shelf.held.take() else { return false };
        self.dirty_shelf();
        if h.moved { self.shelf.kept = h.before; }
        h.moved
    }

    // ------------------------------------------------------------ files, and text

    /// The item under the pointer.
    fn shelf_under(&self) -> Option<ShelfItem> {
        let (x, y) = self.over_at();
        let place = self.shelf_place();
        place.at(x).filter(|_| place.contains(x, y))
    }
    /// Whether what is chosen in Files can be let go on it.
    fn shelf_takes(&self, it: ShelfItem) -> bool {
        let all: Vec<&crate::provider::Item> = self.files.chosen().into_iter().filter_map(|i| self.files.items.get(i)).collect();
        let every = |f: &dyn Fn(&str) -> bool| (1..=FILES_MOST).contains(&all.len()) && all.iter().all(|i| !i.folder && f(&i.name));
        let one = |f: &dyn Fn(&str) -> bool| all.len() == 1 && every(f);
        match it {
            ShelfItem::Terminal => !all.is_empty(),
            ShelfItem::Public => !all.is_empty() && self.files.path != PUBLIC,
            ShelfItem::Notes => one(&is_words),
            ShelfItem::Player => one(&|f| is_media(f) && !is_picture(f)),
            ShelfItem::Software => one(&|f| f.ends_with(".aap")),
            ShelfItem::Program(k) => self.shelf.faces.get(k as usize).is_some_and(|a| match a.name.as_str() {
                EDITOR => every(&is_words),
                PICTURES => every(&is_picture),
                _ => every(&|f| ending(f).is_some_and(|e| a.opens.contains(&e))),
            }),
            _ => false,
        }
    }
    /// The pointer moved with files or text held: what takes it lights up, and where it rests a window may come.
    pub(super) fn shelf_passed(&mut self, files: bool) {
        let it = self.shelf_under();
        let lit = it.filter(|&i| files && self.shelf_takes(i));
        if lit != self.shelf.lit { self.shelf.lit = lit; self.dirty_shelf(); }
        let rests = it.filter(|&i| !matches!(i, ShelfItem::Public | ShelfItem::Find) && !self.windows_of(i).is_empty());
        if rests != self.shelf.rests.map(|r| r.0) { self.shelf.rests = rests.map(|i| (i, self.now + REST_MS)); }
    }
    /// Nothing is held over it any more.
    pub(super) fn shelf_passed_by(&mut self) {
        self.shelf.rests = None;
        if self.shelf.lit.take().is_some() { self.dirty_shelf(); }
    }
    /// Files were let go. False: not on the shelf, or on nothing there that takes them.
    pub(super) fn shelf_dropped(&mut self, all: &[String], p: &mut dyn Provider) -> bool {
        let to = self.shelf_under().filter(|&i| self.shelf_takes(i));
        self.shelf_passed_by();
        let (Some(it), Some(first)) = (to, all.first()) else { return false };
        let word = self.shelf_word(it);
        self.trace.push(format!("drop: {} file(s) on {} on the shelf", all.len(), word));
        match it {
            ShelfItem::Terminal => { self.ensure_open(App::Terminal, p); self.term_paths(all, p); }
            ShelfItem::Public => self.files_dropped(all.to_vec(), PUBLIC, p),
            ShelfItem::Notes => self.open_notes(first, p),
            ShelfItem::Player => self.open_media(first, p),
            ShelfItem::Software => self.open_package(first, p),
            ShelfItem::Program(k) => {
                let name = self.shelf.faces[k as usize].name.clone();
                // (What keeps one from starting would keep the others, too. It has been said once.)
                for f in all { if !self.start_app(&name, f, p) { break; } }
            }
            _ => {}
        }
        true
    }

    // ------------------------------------------------------------ time

    /// A program was started: until its window comes, the shelf shows that it is on its way.
    pub(super) fn shelf_starts(&mut self, name: &str, p: &mut dyn Provider) {
        let Some(k) = self.meet(name, p) else { return };
        self.shelf.starting.retain(|s| s.0 != k);
        self.shelf.starting.push((k, self.now));
        self.dirty_shelf();
    }
    /// A window of it is there.
    pub(super) fn shelf_started(&mut self, prog: &str) {
        let faces = &self.shelf.faces;
        let n = self.shelf.starting.len();
        self.shelf.starting.retain(|s| faces.get(s.0 as usize).is_none_or(|f| f.name != prog));
        if self.shelf.starting.len() != n { self.dirty_shelf(); }
    }
    fn lights_move(&self) -> bool { self.fx.animations && !self.access.reduce_motion && !self.motion.sparing }
    /// How bright the light under it is; 0: it does not start.
    pub(super) fn shelf_light(&self, it: ShelfItem) -> u8 {
        let ShelfItem::Program(k) = it else { return 0 };
        let Some(s) = self.shelf.starting.iter().find(|s| s.0 == k) else { return 0 };
        if !self.lights_move() { return chrome::SHELF_LIGHTS / 2; }
        let n = self.now.saturating_sub(s.1) / STEP_MS % (2 * STEPS);
        let up = if n < STEPS { n } else { 2 * STEPS - n };
        (1 + up * (chrome::SHELF_LIGHTS as u64 - 1) / STEPS) as u8
    }
    pub(super) fn shelf_tick(&mut self, p: &mut dyn Provider) -> bool {
        let mut new = self.slide_tick();
        if let Some((it, _)) = self.shelf.rests.filter(|r| self.now >= r.1) {
            // Once, as long as the pointer stays there.
            self.shelf.rests = Some((it, NEVER));
            let its = self.windows_of(it);
            let last = self.wins.iter().rev().filter(|w| its.contains(&w.app)).min_by_key(|w| w.min).map(|w| w.app);
            if let Some(a) = last.filter(|_| self.locked.is_none()) {
                let word = self.shelf_word(it);
                self.trace.push(format!("shelf: {} comes to the front for what is held", word));
                self.ensure_open(a, p);
                new = true;
            }
        }
        let (n, now) = (self.shelf.starting.len(), self.now);
        self.shelf.starting.retain(|s| now < s.1 + START_MS);
        if n > 0 && (self.shelf.starting.len() != n || self.lights_move()) { self.dirty_shelf(); new = true; }
        new
    }
    pub(super) fn shelf_wake(&self) -> Option<u64> {
        let rests = self.shelf.rests.map(|r| r.1).filter(|&t| t != NEVER);
        let first = self.shelf.starting.iter().map(|s| if self.lights_move() { self.now - self.now.saturating_sub(s.1) % STEP_MS + STEP_MS } else { s.1 + START_MS }).min();
        rests.into_iter().chain(first).chain(self.slide_wake()).min()
    }

    fn item_sign(&self, it: ShelfItem) -> Sign {
        match it {
            ShelfItem::Program(k) => self.shelf.faces.get(k as usize).map_or(Sign::Own(icons::AppIcon::Program), |f| f.sign.clone()),
            it => Sign::Own(it.own().map_or(icons::AppIcon::Program, |o| o.3)),
        }
    }
    /// The icons that go with it, and those of what is gone.
    pub(super) fn shelf_signs(&self, now: &shelf::Drawn) -> (Vec<(Sign, chrome::ShelfLook)>, Vec<Sign>) {
        (now.place.items().iter().zip(now.look).map(|((it, _), look)| (self.item_sign(*it), look)).collect(), now.gone.iter().map(|g| self.item_sign(g.0)).collect())
    }
}

/// Files that Notes and the Text Editor take: anything that is not known to be something else.
pub(super) fn is_words(name: &str) -> bool { !name.ends_with(".aap") && !is_media(name) && !is_picture(name) && ending(name).is_none_or(|e| e != "pdf") }
