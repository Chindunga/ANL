//! The magnifier: how much it enlarges, and which part of the screen it shows. That is around the pointer when the
//! pointer was used last, and where the keyboard is (the caret in text) when a key was pressed last. The kernel
//! enlarges the finished picture and takes the place from [`Desktop::view`].
use super::*;

/// How many of `all` pixels show when they are enlarged `z` times.
fn shown(all: i32, z: i32) -> i32 { (all + z - 1) / z }

/// What to show around the pointer at `p`: the point under it is shown where it is, so clicks need no translation.
fn around(p: i32, all: i32, z: i32) -> i32 { let p = p.clamp(0, (all - 1).max(0)); p - p / z }

/// Where to show `view` of `all` pixels so that the `len` pixels at `a` are among them, with a margin: as near to
/// `from` as that can be. Of what is longer than the view its start shows (`end`: its end).
fn reach(a: i32, len: i32, from: i32, view: i32, all: i32, end: bool) -> i32 {
    let pad = ((view - len) / 2).clamp(0, view / 6);
    let to = if len >= view { if end { a + len - view } else { a } }
        else if a - pad < from { a - pad }
        else if a + len + pad > from + view { a + len + pad - view }
        else { from };
    to.clamp(0, all - view)
}

impl Desktop {
    /// More (1), less (-1) or no (0) magnifying. The person's choice is kept, but not while the sign-in screen or a
    /// question is in front: then it is once that is gone (`keep_zoom`).
    pub(super) fn zoom_key(&mut self, d: i8, p: &mut dyn Provider) -> Redraw {
        let r = self.set_zoom(match d { 0 => 1, d if d > 0 => self.zoom + 1, _ => self.zoom.saturating_sub(1) });
        if r != Redraw::None { self.zoom_unsaved = true; self.keep_zoom(p); }
        r
    }

    /// Remembers a magnifier factor chosen with the keys, through the shell (`~/.aura-prefs`).
    pub(super) fn keep_zoom(&mut self, p: &mut dyn Provider) {
        if !self.zoom_unsaved || self.locked.is_some() || self.prompt.is_some() || self.elevate.is_some() { return; }
        self.zoom_unsaved = false;
        self.run_quiet(&format!("a11y zoom {}", self.zoom), p);
    }

    /// Whether the factor was chosen where it could not be kept yet.
    pub fn zoom_chosen(&self) -> bool { self.zoom_unsaved }

    /// Takes the pointer (its pixel) and the magnifier over from the desktop shown before this one. `chosen`: the factor, and the volume, were
    /// chosen where they could not be kept yet.
    pub fn carry(&mut self, cursor: (i32, i32), zoom: u32, (chosen, volume): (bool, bool)) {
        self.carry_volume(volume);
        self.cursor = self.cursor_from_px(cursor.0, cursor.1);
        self.zoom = zoom.clamp(1, ZOOM_MAX);
        self.zoom_unsaved = chosen;
        self.view_at = None;
    }

    /// Sets the magnifier factor (clamped to 1..=ZOOM_MAX).
    pub fn set_zoom(&mut self, z: u32) -> Redraw {
        let z = z.clamp(1, ZOOM_MAX);
        if z == self.zoom { return Redraw::None; }
        self.zoom = z;
        if z == 1 { self.view_at = None; }
        self.comp.present_full();
        self.trace.push(if z == 1 { String::from("magnifier: off") } else { format!("magnifier: {}x", z) });
        Redraw::Full
    }

    /// Whether a key was pressed last (true), or the pointer was used.
    pub(super) fn led_by(&mut self, keys: bool) {
        self.keys_lead = keys;
        if !keys { self.view_at = None; }
    }

    /// Top left corner of the part of the primary output the magnifier shows, in pixels.
    pub fn view(&self) -> (i32, i32) {
        let (z, at) = (self.zoom.max(1) as i32, self.cursor_px());
        self.view_at.unwrap_or_else(|| (around(at.0, self.screen.0 as i32, z), around(at.1, self.screen.1 as i32, z)))
    }

    /// Moves the view to where the keyboard is, if a key was pressed last; run before each frame.
    pub(super) fn follow_keyboard(&mut self) {
        if self.zoom <= 1 || !self.keys_lead { return; }
        let from = self.view();
        let to = self.keyboard_spot().map_or(from, |r| {
            let (z, w, h, s) = (self.zoom as i32, self.screen.0 as i32, self.screen.1 as i32, self.scale.times());
            let px = |v: f32| (v * s) as i32;
            (reach(px(r.x), px(r.w), from.0, shown(w, z), w, self.locale.rtl), reach(px(r.y), px(r.h), from.1, shown(h, z), h, false))
        });
        self.view_at = Some(to);
        if to != from { self.trace.push(format!("magnifier: moves to {},{} with the keyboard", to.0, to.1)); }
    }

    /// Where the keyboard is on the screen: the caret in text, or the control or row that has it.
    fn keyboard_spot(&mut self) -> Option<Rect> {
        if let Some(s) = &self.switcher { return Some(centre::switcher_rect(self.w as f32, self.h as f32, s.0.len())); }
        if self.keyboard_app() == Some(App::Terminal) {
            let r = self.wins[self.idx(App::Terminal)?].r;
            let line = self.term_line();
            return apps::term_spot(&mut self.fonts, &self.term, r.w, r.h, line).map(|c| Rect::new(r.x + c.x, r.y + c.y, c.w, c.h));
        }
        let t = self.a11y_tree();
        let n = t.focused()?;
        Some(n.children.iter().find(|c| c.is_caret()).unwrap_or(n).bounds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_moves_as_little_as_it_can() {
        // 1280 pixels, twice as large: 640 show, with a margin of 106.
        let at = |a, len, from| reach(a, len, from, 640, 1280, false);
        assert_eq!(at(300, 100, 100), 100, "it shows already");
        assert_eq!(at(700, 8, 100), 700 + 8 + 106 - 640);
        assert_eq!(at(150, 8, 100), 150 - 106);
        assert_eq!((at(0, 8, 300), at(1272, 8, 0)), (0, 640), "no farther than the edges");
        // The margin gives way to what is nearly as wide as the view, and what is wider shows from its start.
        assert_eq!(at(400, 600, 0), 400 + 600 + 20 - 640);
        assert_eq!((at(200, 900, 0), reach(200, 900, 0, 640, 1280, true)), (200, 460));
        assert_eq!(at(-50, 900, 500), 0);
    }

    #[test]
    fn the_pointer_stays_where_it_is() {
        for z in 1..=4 {
            for (all, p) in [(1280, 0), (1280, 640), (1280, 1279), (800, 799), (1366, 1365)] {
                let o = around(p, all, z);
                assert_eq!(o + p / z, p, "shown where it is");
                assert!(o >= 0 && o <= all - shown(all, z), "{z}x {p} of {all}: {o}");
            }
        }
        assert_eq!(shown(800, 3), 267);
    }
}
