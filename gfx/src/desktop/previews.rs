//! Small pictures of the pictures in a folder, for Files with everything as cards.
//!
//! Only what shows is read, one picture after the other, each by a decoder process of its own (`Provider::preview`); it comes
//! with [`Desktop::previewed`]. What was read is kept while there is room, until the file changes. A picture that cannot be
//! read, or that is not to be seen by whoever passes by, has the sign of its kind. Names are never logged, only how many.

use super::*;
use crate::canvas::mix;
use crate::filelist::How;
use crate::provider::Item;

/// The most one has, in points: it fits the narrowest card.
pub const SIZE: (usize, usize) = (100, 78);
/// So much memory they have together, and so many files are remembered. The ones that show stay in any case, and when they take
/// all of it the rest is not read.
const MOST_PIXELS: usize = 4 << 20;
const MOST_FILES: usize = 1000;

/// A file as it was, and for how many pixels.
#[derive(Clone, PartialEq, Eq)]
struct Key { path: String, size: u64, changed: u64, room: (u32, u32) }

/// `pic`: None where there is none.
struct Small { key: Key, pic: Option<Canvas>, seen: u64 }

#[derive(Default)]
pub struct Previews {
    have: Vec<Small>,
    /// Which is on its way.
    asked: Option<Key>,
    /// How often something was looked for, and what was said last of how many there are.
    turn: u64,
    said: (usize, usize),
}

fn key(dir: &str, it: &Item, scale: Scale) -> Key {
    Key { path: Desktop::join(dir, &it.name), size: it.size, changed: it.changed, room: (scale.px(SIZE.0) as u32, scale.px(SIZE.1) as u32) }
}

impl Previews {
    /// The small picture of a file in `dir`, on a screen of this scale, once it is there.
    pub fn of(&self, dir: &str, it: &Item, scale: Scale) -> Option<&Canvas> {
        if it.folder || !is_picture(&it.name) || self.have.is_empty() { return None; }
        let k = key(dir, it, scale);
        self.have.iter().find(|s| s.key == k)?.pic.as_ref()
    }
    pub fn forget(&mut self) { *self = Previews::default(); }
    /// How much they take.
    pub fn pixels(&self) -> usize { self.have.iter().filter_map(|s| s.pic.as_ref()).map(|c| c.px.len()).sum() }
    /// Makes room for another one; false: all that there is shows.
    fn room(&mut self, more: usize) -> bool {
        while self.pixels() + more > MOST_PIXELS || self.have.len() >= MOST_FILES {
            let Some(i) = (0..self.have.len()).filter(|&i| self.have[i].seen < self.turn).min_by_key(|&i| self.have[i].seen) else { return false };
            self.have.swap_remove(i);
        }
        true
    }
}

/// A thin line around it, so that a picture as light or as dark as the card has an edge.
fn edge(cv: &mut Canvas) {
    let (w, h, t) = (cv.pw, cv.ph, cv.scale().px(1).max(1));
    if w < 24 * t || h < 24 * t { return; }
    for (i, c) in cv.px.iter_mut().enumerate() {
        let (x, y) = (i % w, i / w);
        if x < t || y < t || x >= w - t || y >= h - t { *c = mix(*c, 0x80_80_80, 0.4); }
    }
}

impl Desktop {
    /// The pictures that show in Files as cards, from the top.
    fn previews_wanted(&self) -> Vec<Key> {
        let s = &self.files;
        if s.view.how != How::Cards || s.error.is_some() || self.locked.is_some() { return Vec::new(); }
        let Some(r) = self.wins.iter().find(|w| w.app == App::Files && !w.min).map(|w| w.r) else { return Vec::new() };
        if !s.items.iter().any(|i| !i.folder && is_picture(&i.name)) { return Vec::new(); }
        let g = apps::files_layout(s, r.w, r.h, s.scroll);
        g.slots.iter().filter(|c| c.y + c.h > g.top && c.y < g.top + g.view).map(|c| &s.items[c.item])
            .filter(|i| !i.folder && is_picture(&i.name)).map(|i| key(&s.path, i, self.scale)).collect()
    }

    /// Asks for the next picture that shows and is not there. One that does not show any more is given up.
    pub(super) fn previews_tick(&mut self, p: &mut dyn Provider) {
        let want = self.previews_wanted();
        let s = &mut self.files.small;
        s.turn += 1;
        for k in s.have.iter_mut().filter(|k| want.contains(&k.key)) { k.seen = s.turn; }
        if s.asked.as_ref().is_some_and(|a| !want.contains(a)) { s.asked = None; let _ = p.preview("", 0, 0); }
        if want.is_empty() || s.asked.is_some() { return; }
        let of = want.len();
        for k in want {
            if s.have.iter().any(|h| h.key == k) { continue; }
            if !s.room(k.room.0 as usize * k.room.1 as usize) { return; }
            match p.preview(&k.path, k.room.0, k.room.1) {
                Ok(()) => { s.asked = Some(k); return; }
                Err(_) => { let seen = s.turn; s.have.push(Small { key: k, pic: None, seen }); }
            }
        }
        // Each that shows was read.
        let there = (s.have.iter().filter(|h| h.seen == s.turn && h.pic.is_some()).count(), of);
        if there != s.said { s.said = there; self.trace.push(format!("files: small pictures: {} of {} there", there.0, there.1)); }
    }

    /// The picture that was asked for last, or why there is none.
    pub fn previewed(&mut self, pic: Result<(&[u32], usize, usize), String>, p: &mut dyn Provider) -> Redraw {
        let Some(k) = self.files.small.asked.take() else { return Redraw::None };
        let pic = pic.ok().filter(|(px, w, h)| *w > 0 && *h > 0 && *w <= k.room.0 as usize && *h <= k.room.1 as usize && px.len() == w * h).map(|(px, w, h)| {
            let mut cv = Canvas::of_pixels(w, h, self.scale, 0);
            cv.px.copy_from_slice(px);
            edge(&mut cv);
            cv
        });
        let new = pic.is_some();
        let seen = self.files.small.turn;
        self.files.small.have.push(Small { key: k, pic, seen });
        if new { self.mark_content(App::Files); }
        self.previews_tick(p);
        if new { Redraw::Full } else { Redraw::None }
    }
}
