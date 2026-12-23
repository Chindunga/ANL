//! The compositor (graphics stage 3): surfaces, damage, clipping and layer order. It knows nothing of apps,
//! focus or placement; the window manager (`desktop.rs`) decides those and hands it a [`Scene`] each time the
//! desktop layer must be composed again.
//!
//! * `under` is the desktop layer: wallpaper, then the windows bottom to top (shadow, then body through its
//!   corner mask), then the window manager's chrome (shelf and bar).
//! * `back` is the frame: `under` plus overlays the window manager draws on top (Find panel, prompts, toasts,
//!   pointer).
//! * The damage says what the next frame changes; composition is limited to its bounds where that pays.
//!
//! Test images turn on `verify`: every 4th clipped composition is compared with a full one, and every frame
//! with partial damage is checked for changed pixels outside the damage. Both report through `trace`.
use crate::canvas::Canvas;
use crate::damage::{Damage, Region};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// One window in the scene, bottom to top.
/// A clip rectangle: x0, y0, x1, y1 (ends exclusive).
type Clip = (usize, usize, usize, usize);

pub struct WinLayer<'a> {
    pub body: &'a Canvas,
    /// Corner mask of the body (one byte per pixel).
    pub mask: &'a [u8],
    /// Shadow map, `shadow_w` wide, placed `margin` pixels outside the body on every side.
    pub shadow: &'a [u8],
    pub shadow_w: usize,
    pub margin: usize,
    /// The part of the shadow map hidden by the body (x0, y0, x1, y1 in shadow-map coordinates).
    pub hole: (usize, usize, usize, usize),
    pub x: i32,
    pub y: i32,
}

/// What the desktop layer shows, in order.
pub struct Scene<'a> {
    pub wallpaper: &'a Canvas,
    pub windows: Vec<WinLayer<'a>>,
    /// Glass (blurring what lies beneath it) starts this far down: a clip that reaches it grows to the full
    /// width and the bottom of the screen.
    pub glass_from_y: usize,
}

/// Where an extended output stands beside the primary one (docs/GRAPHICS.md). Desktop coordinates keep the
/// primary output at `0..w` x `0..h`; the extended output's desktop origin follows from the side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side { Right, Left, Above, Below }

impl Side {
    pub fn from_u8(v: u8) -> Side { match v { 1 => Side::Left, 2 => Side::Above, 3 => Side::Below, _ => Side::Right } }
    pub fn as_u8(self) -> u8 { match self { Side::Right => 0, Side::Left => 1, Side::Above => 2, Side::Below => 3 } }
    /// The word devd and `display` use for it ("extend" is right).
    pub fn role(self) -> &'static str { match self { Side::Right => "extend", Side::Left => "extend-left", Side::Above => "extend-above", Side::Below => "extend-below" } }
    pub fn from_role(r: &str) -> Option<Side> {
        match r { "extend" => Some(Side::Right), "extend-left" => Some(Side::Left), "extend-above" => Some(Side::Above), "extend-below" => Some(Side::Below), _ => None }
    }
    /// How it reads in a sentence: "right of", "left of", "above", "below".
    pub fn words(self) -> &'static str { match self { Side::Right => "right of", Side::Left => "left of", Side::Above => "above", Side::Below => "below" } }
    /// Desktop origin of a `w2` x `h2` output on this side of a `w` x `h` primary output.
    pub fn origin(self, w: i32, h: i32, w2: i32, h2: i32) -> (i32, i32) {
        match self { Side::Right => (w, 0), Side::Left => (-w2, 0), Side::Above => (0, -h2), Side::Below => (0, h) }
    }
}

/// Moves a desktop point onto the nearest output: the primary `w` x `h` one, or a `w2` x `h2` one on `side`
/// (none when `w2` is 0). The pointer may cross from one to the other only where they touch.
pub fn clamp_to_outputs(x: i32, y: i32, w: i32, h: i32, side: Side, w2: i32, h2: i32) -> (i32, i32) {
    let into = |x0: i32, y0: i32, rw: i32, rh: i32| (x.clamp(x0, x0 + rw - 1), y.clamp(y0, y0 + rh - 1));
    let p = into(0, 0, w, h);
    if w2 <= 0 || h2 <= 0 { return p; }
    let (ex, ey) = side.origin(w, h, w2, h2);
    let e = into(ex, ey, w2, h2);
    let d = |q: (i32, i32)| (q.0 - x).abs() as i64 + (q.1 - y).abs() as i64;
    if d(e) < d(p) { e } else { p }
}

/// An extended output that is not simply right of the primary one. The canvas keeps the primary output at
/// `0..w` x `0..h` and the extended one at `w..w + w2` x `0..h2` (as the screen buffer does), so the extended
/// output's desktop rectangle, from `(ex, ey)`, lies `(w - ex, -ey)` away in the canvas. Windows and the
/// pointer use desktop coordinates; the compositor folds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fold { pub w: i32, pub h: i32, pub ex: i32, pub ey: i32, pub w2: i32, pub h2: i32 }

impl Fold {
    pub fn new(side: Side, w: i32, h: i32, w2: i32, h2: i32) -> Fold {
        let (ex, ey) = side.origin(w, h, w2, h2);
        Fold { w, h, ex, ey, w2, h2 }
    }
    /// Canvas offset of the extended output's part.
    pub fn shift(&self) -> (i32, i32) { (self.w - self.ex, -self.ey) }
    /// Canvas point of a desktop point, if a pixel of an output is there.
    pub fn point(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        if x >= 0 && x < self.w && y >= 0 && y < self.h { return Some((x, y)); }
        let (dx, dy) = self.shift();
        (x >= self.ex && x < self.ex + self.w2 && y >= self.ey && y < self.ey + self.h2).then_some((x + dx, y + dy))
    }
    /// Whether a desktop rectangle reaches the extended output.
    pub fn reaches_ext(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> bool {
        x0 < self.ex + self.w2 && self.ex < x1 && y0 < self.ey + self.h2 && self.ey < y1
    }
    /// The canvas region of a desktop rectangle: each output's part, and one box around both when it lies
    /// across an edge (damage may be larger than the change, never smaller).
    pub fn region(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> Region {
        let (dx, dy) = self.shift();
        let p = meet_i((x0, y0, x1, y1), (0, 0, self.w, self.h));
        let e = meet_i((x0, y0, x1, y1), (self.ex, self.ey, self.ex + self.w2, self.ey + self.h2)).map(|c| (c.0 + dx, c.1 + dy, c.2 + dx, c.3 + dy));
        match (p, e) {
            (Some(a), Some(b)) => Region::from_i32(a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)),
            (Some(a), None) | (None, Some(a)) => Region::from_i32(a.0, a.1, a.2, a.3),
            (None, None) => Region::from_i32(0, 0, 0, 0),
        }
    }
}

fn meet_i(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> Option<(i32, i32, i32, i32)> {
    let c = (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3));
    (c.0 < c.2 && c.1 < c.3).then_some(c)
}

/// A desktop rectangle as a canvas region, with or without a fold.
pub fn desk_region(fold: Option<Fold>, x0: i32, y0: i32, x1: i32, y1: i32) -> Region {
    match fold { Some(f) => f.region(x0, y0, x1, y1), None => Region::from_i32(x0, y0, x1, y1) }
}

fn meet(a: Clip, b: Clip) -> Option<Clip> {
    let c = (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3));
    (c.0 < c.2 && c.1 < c.3).then_some(c)
}

pub struct Compositor {
    /// Set while an extended output lies left of, above or below the primary one.
    pub fold: Option<Fold>,
    pub w: usize,
    pub h: usize,
    pub under: Canvas,
    pub back: Canvas,
    damage: Damage,
    /// Changes recorded so far (lets an entry point tell whether it recorded any).
    marks: u32,
    needs_compose: bool,
    pub verify: bool,
    pub misses: u64,
    pub clipped: u64,
    checks: u64,
    pub body_diffs: u64,
    /// Pixels composed (all compositions), and whether a composition used more than one rectangle yet.
    pub composed_px: u64,
    multi: bool,
    whole_from: Option<&'static core::panic::Location<'static>>,
    whole_seen: Vec<String>,
    pub trace: Vec<String>,
}

impl Compositor {
    pub fn new(w: usize, h: usize) -> Self {
        Self { fold: None, w, h, under: Canvas::new(w, h, 0), back: Canvas::new(w, h, 0), damage: Damage::new(w as u32, h as u32), marks: 0,
               needs_compose: true, verify: false, misses: 0, clipped: 0, checks: 0, body_diffs: 0, composed_px: 0, multi: false, whole_from: None, whole_seen: Vec::new(), trace: Vec::new() }
    }

    // ------------------------------------------------------------ damage

    /// Something changed whose extent is not tracked: compose again and present everything.
    #[track_caller]
    pub fn recompose_all(&mut self) { self.whole_at(); self.needs_compose = true; self.damage.add_full(); self.marks = self.marks.wrapping_add(1); }
    /// A change of the desktop layer confined to `r`.
    pub fn recompose(&mut self, r: Region) { self.needs_compose = true; self.damage.add(r); self.marks = self.marks.wrapping_add(1); }
    /// The desktop layer must be composed again; its damage will be added once known (a window body diff).
    pub fn recompose_later(&mut self) { self.needs_compose = true; self.marks = self.marks.wrapping_add(1); }
    /// An overlay changed inside `r`: present it again (the desktop layer stays).
    pub fn present(&mut self, r: Region) { self.damage.add(r); self.marks = self.marks.wrapping_add(1); }
    /// Present `r` too, without counting a change (the pointer, a toast touched by other damage).
    pub fn also(&mut self, r: Region) { self.damage.add(r); }
    /// Present the whole screen (without counting a change).
    #[track_caller]
    pub fn present_full(&mut self) { self.whole_at(); self.damage.add_full(); }
    pub fn marks(&self) -> u32 { self.marks }
    /// After an entry point that asked for a frame: if it recorded no change, the change was untracked.
    #[track_caller]
    pub fn settle(&mut self, marks: u32, redraw: bool) { if redraw && self.marks == marks { self.whole_at(); self.damage.add_full(); } }
    /// Test images: remembers where whole-screen damage came from (the caller's file and line).
    #[track_caller]
    fn whole_at(&mut self) { if self.verify && self.whole_from.is_none() { self.whole_from = Some(core::panic::Location::caller()); } }
    pub fn needs_compose(&self) -> bool { self.needs_compose }
    /// Diffs found nothing and nothing else asked: no composition is needed after all.
    pub fn drop_compose_if_undamaged(&mut self) { if self.damage.is_empty() { self.needs_compose = false; } }
    pub fn damage(&self) -> &Damage { &self.damage }
    pub fn take_damage(&mut self) -> Vec<Region> {
        if self.verify && (self.damage.is_full() || self.damage.is_empty()) {
            // Test images: name each place that made a frame whole, the first time it does.
            let at = self.whole_from.map_or_else(|| String::from("nothing recorded"), |l| format!("{}:{}", l.file().rsplit('/').next().unwrap_or(""), l.line()));
            if !self.whole_seen.contains(&at) {
                self.trace.push(format!("damage: whole screen from {}", at));
                self.whole_seen.push(at);
            }
        }
        self.whole_from = None;
        self.damage.take()
    }
    /// Partial damage: some, but not the whole screen.
    pub fn partial(&self) -> bool { !self.damage.is_full() && !self.damage.is_empty() }

    // ------------------------------------------------------------ composition

    /// Where the desktop layer must be composed again: the damaged rectangles, or everything (None). The shelf is
    /// frosted glass that blurs what lies beneath its whole rectangle, so a rectangle reaching into it grows to
    /// cover the whole band (its label and shadow included); everything else is drawn pixel by pixel and clips
    /// exactly. Overlapping rectangles merge, so no pixel is composed twice.
    fn clips(&self, glass_from_y: usize) -> Option<Vec<Clip>> {
        if self.damage.is_full() || self.damage.is_empty() { return None; }
        let mut v: Vec<Clip> = Vec::new();
        for r in self.damage.rects() {
            let (mut x0, mut y0, mut x1, mut y1) = (r.x0 as usize, r.y0 as usize, (r.x1 as usize).min(self.w), (r.y1 as usize).min(self.h));
            if y1 > glass_from_y { x0 = 0; x1 = self.w; y0 = y0.min(glass_from_y); y1 = self.h; }
            if x0 < x1 && y0 < y1 { v.push((x0, y0, x1, y1)); }
        }
        // Merge until no two overlap.
        let mut i = 0;
        while i < v.len() {
            let mut j = i + 1;
            let mut merged = false;
            while j < v.len() {
                let (a, b) = (v[i], v[j]);
                if a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3 {
                    v[i] = (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3));
                    v.swap_remove(j);
                    merged = true;
                } else { j += 1; }
            }
            if !merged { i += 1; }
        }
        if v.is_empty() { return None; }
        // Not worth it when most of the screen is involved anyway.
        let area: usize = v.iter().map(|c| (c.2 - c.0) * (c.3 - c.1)).sum();
        if area * 4 >= self.w * self.h * 3 { return None; }
        Some(v)
    }

    /// Composes the desktop layer from `scene`, then `chrome` on top (the window manager's shelf and bar),
    /// limited to the damaged rectangles where that pays.
    pub fn compose(&mut self, scene: &Scene, chrome: &mut dyn FnMut(&mut Canvas)) {
        let clips = self.clips(scene.glass_from_y);
        match &clips {
            None => self.layers(None, scene, chrome),
            Some(v) => for &c in v { self.layers(Some(c), scene, chrome); },
        }
        if let Some(v) = clips {
            self.clipped += 1;
            let area: usize = v.iter().map(|c| (c.2 - c.0) * (c.3 - c.1)).sum();
            self.composed_px += area as u64;
            if self.clipped == 1 {
                self.trace.push(format!("compose: clipped to {} rectangle(s), {} of {} pixels", v.len(), area, self.w * self.h));
            }
            if v.len() > 1 && !self.multi {
                self.multi = true;
                self.trace.push(format!("compose: {} separate rectangles, {} of {} pixels", v.len(), area, self.w * self.h));
            }
            // Test images: now and then, the clipped result must equal a full composition.
            if self.verify && self.clipped % 4 == 1 {
                let clipped = self.under.px.clone();
                self.layers(None, scene, chrome);
                self.checks += 1;
                if let Some(i) = clipped.iter().zip(self.under.px.iter()).position(|(a, b)| a != b) {
                    let n = clipped.iter().zip(self.under.px.iter()).filter(|(a, b)| a != b).count();
                    let (x0, y0, x1, y1) = v[0];
                    self.trace.push(format!("compose: {} pixels differ from a full composition, first at {},{} ({} clip(s), first {},{} {}x{})",
                        n, i % self.w, i / self.w, v.len(), x0, y0, x1 - x0, y1 - y0));
                }
            }
        } else {
            self.composed_px += (self.w * self.h) as u64;
        }
        self.needs_compose = false;
    }

    fn layers(&mut self, clip: Option<(usize, usize, usize, usize)>, scene: &Scene, chrome: &mut dyn FnMut(&mut Canvas)) {
        self.under.set_clip(clip);
        self.under.blit_from(scene.wallpaper);
        match self.fold {
            None => for l in &scene.windows {
                self.under.shade(l.shadow, l.shadow_w, l.x - l.margin as i32, l.y - l.margin as i32, l.hole);
                self.under.blit_masked(l.body, l.mask, l.x, l.y);
            },
            Some(f) => {
                // The primary output's part of each window, then the part on the extended output.
                let all = clip.unwrap_or((0, 0, self.w, self.h));
                let (w, w2, h2) = (f.w as usize, f.w2 as usize, (f.h2 as usize).min(self.h));
                let parts = [(meet(all, (0, 0, w, (f.h as usize).min(self.h))), (0, 0)), (meet(all, (w, 0, w + w2, h2)), f.shift())];
                for (k, (c, (dx, dy))) in parts.into_iter().enumerate() {
                    let Some(c) = c else { continue };
                    self.under.set_clip(Some(c));
                    for l in &scene.windows {
                        let m = l.margin as i32;
                        if k == 1 && !f.reaches_ext(l.x - m, l.y - m, l.x + l.body.w as i32 + m, l.y + l.body.h as i32 + m + 32) { continue; }
                        self.under.shade(l.shadow, l.shadow_w, l.x + dx - m, l.y + dy - m, l.hole);
                        self.under.blit_masked(l.body, l.mask, l.x + dx, l.y + dy);
                    }
                }
                self.under.set_clip(clip);
            }
        }
        chrome(&mut self.under);
        self.under.set_clip(None);
    }

    // ------------------------------------------------------------ frames

    /// Test images: the frame as the screen shows it now, to check the next one against.
    pub fn snapshot(&self) -> Option<Vec<u32>> { (self.verify && self.partial()).then(|| self.back.px.clone()) }

    /// Every pixel that changed since `before` must lie in a reported region; if not, report it and present
    /// the whole screen.
    pub fn check_frame(&mut self, before: Vec<u32>) {
        if self.damage.is_full() { return; }
        let w = self.w;
        let rects = self.damage.rects().to_vec();
        let mut missed = 0u64;
        let mut first = None;
        for (i, (a, b)) in before.iter().zip(self.back.px.iter()).enumerate() {
            if a == b { continue; }
            let (x, y) = ((i % w) as u32, (i / w) as u32);
            if !rects.iter().any(|r| x >= r.x0 && x < r.x1 && y >= r.y0 && y < r.y1) {
                missed += 1;
                if first.is_none() { first = Some((x, y)); }
            }
        }
        if missed > 0 {
            self.misses += 1;
            let (x, y) = first.unwrap_or_default();
            self.trace.push(format!("damage: {} pixels changed outside the {} reported region(s), first at {},{}", missed, rects.len(), x, y));
            self.damage.add_full();
        }
    }

    /// A window body was drawn again: damage the bounds of what changed (`old` is its previous pixels, `None`
    /// if it had none of this size), placed at `x`, `y`. Returns the changed size, if any.
    pub fn body_changed(&mut self, old: Option<&[u32]>, new: &Canvas, x: i32, y: i32) -> Option<(usize, usize)> {
        let (bw, bh) = (new.w, new.h);
        let Some(old) = old else {
            self.damage.add(desk_region(self.fold, x, y, x + bw as i32 + 1, y + bh as i32 + 1));
            return Some((bw, bh));
        };
        let (x0, y0, x1, y1) = diff_bounds(old, &new.px, bw, bh)?;
        self.body_diffs += 1;
        self.damage.add(desk_region(self.fold, x + x0 as i32, y + y0 as i32, x + x1 as i32, y + y1 as i32));
        Some((x1 - x0, y1 - y0))
    }
}

/// The bounds (x0, y0, x1, y1, exclusive) of the pixels that differ between two `w` x `h` images.
pub fn diff_bounds(old: &[u32], new: &[u32], w: usize, h: usize) -> Option<(usize, usize, usize, usize)> {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for row in 0..h {
        let (a, b) = (&old[row * w..(row + 1) * w], &new[row * w..(row + 1) * w]);
        if a == b { continue; }
        let first = a.iter().zip(b).position(|(p, q)| p != q).unwrap_or(0);
        let last = w - a.iter().rev().zip(b.iter().rev()).position(|(p, q)| p != q).unwrap_or(0);
        x0 = x0.min(first); x1 = x1.max(last); y0 = y0.min(row); y1 = y1.max(row + 1);
    }
    (x1 > x0).then_some((x0, y0, x1, y1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_maps_desktop_rectangles_to_the_canvas() {
        let f = Fold::new(Side::Left, 1280, 800, 1024, 768);
        assert_eq!(f.point(-1, 0), Some((2303, 0)));
        assert_eq!(f.point(-1024, 5), Some((1280, 5)));
        assert_eq!(f.point(5, 5), Some((5, 5)));
        assert_eq!(f.point(-5, 790), None);
        // On the extended output (left of the primary): moved right by both widths.
        assert_eq!(f.region(-300, 10, -100, 20).tuple(), (2004, 10, 2204, 20));
        // On the primary: clipped to it (the canvas right of it belongs to the extended output).
        assert_eq!(f.region(1200, 0, 1400, 5).tuple(), (1200, 0, 1280, 5));
        // Across the edge: both parts, so the whole width.
        assert_eq!(f.region(-50, 0, 50, 5).tuple(), (0, 0, 2304, 5));
        assert_eq!(desk_region(None, -50, 0, 50, 5).tuple(), (0, 0, 50, 5));
        // Above: desktop y -768..0 is the canvas right of the primary output.
        let a = Fold::new(Side::Above, 1280, 800, 1024, 768);
        assert_eq!(a.point(10, -768), Some((1290, 0)));
        assert_eq!(a.point(1100, -10), None);
        assert_eq!(a.region(100, -100, 300, 50).tuple(), (100, 0, 1580, 768));
        // Below: from desktop y 800.
        let b = Fold::new(Side::Below, 1280, 800, 1024, 768);
        assert_eq!(b.point(0, 800), Some((1280, 0)));
        assert_eq!(b.region(0, 900, 10, 1000).tuple(), (1280, 100, 1290, 200));
    }

    #[test]
    fn the_pointer_stays_on_an_output() {
        assert_eq!(clamp_to_outputs(2000, 5, 1280, 800, Side::Right, 1024, 768), (2000, 5));
        assert_eq!(clamp_to_outputs(2000, 790, 1280, 800, Side::Right, 1024, 768), (2000, 767));
        assert_eq!(clamp_to_outputs(2600, 790, 1280, 800, Side::Right, 1024, 768), (2303, 767));
        assert_eq!(clamp_to_outputs(1290, 799, 1280, 800, Side::Right, 1024, 768), (1279, 799));
        assert_eq!(clamp_to_outputs(-50, 10, 1280, 800, Side::Above, 1024, 768), (0, 10));
        assert_eq!(clamp_to_outputs(500, -300, 1280, 800, Side::Above, 1024, 768), (500, -300));
        assert_eq!(clamp_to_outputs(1200, -300, 1280, 800, Side::Above, 1024, 768), (1023, -300));
        assert_eq!(clamp_to_outputs(500, 1700, 1280, 800, Side::Below, 1024, 768), (500, 1567));
        assert_eq!(clamp_to_outputs(500, -3, 1280, 800, Side::Right, 0, 0), (500, 0));
    }

    #[test]
    fn diff_bounds_finds_the_changed_box() {
        let (w, h) = (10, 6);
        let old = alloc::vec![0u32; w * h];
        let mut new = old.clone();
        assert_eq!(diff_bounds(&old, &new, w, h), None);
        new[2 * w + 3] = 1;
        new[4 * w + 7] = 1;
        assert_eq!(diff_bounds(&old, &new, w, h), Some((3, 2, 8, 5)));
    }

    #[test]
    fn body_change_damages_only_the_changed_part() {
        let mut c = Compositor::new(100, 80);
        c.take_damage();
        let mut body = Canvas::new(20, 10, 0);
        let old = body.px.clone();
        body.px[5 * 20 + 4] = 0xFFFFFF;
        assert_eq!(c.body_changed(Some(&old), &body, 30, 40), Some((1, 1)));
        let d = c.take_damage();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].tuple(), (34, 45, 35, 46));
        // Nothing changed: no damage.
        let same = body.px.clone();
        assert_eq!(c.body_changed(Some(&same), &body, 30, 40), None);
        assert!(c.damage().is_empty());
    }

    #[test]
    fn clips_grow_over_glass_merge_and_give_up_near_full() {
        let mut c = Compositor::new(100, 100);
        c.take_damage();
        c.recompose(Region::new(10, 10, 20, 20));
        assert_eq!(c.clips(80), Some(alloc::vec![(10, 10, 20, 20)]));
        // Two distant changes stay two rectangles.
        c.recompose(Region::new(60, 5, 70, 15));
        assert_eq!(c.clips(80).map(|v| v.len()), Some(2));
        c.take_damage();
        c.recompose(Region::new(10, 85, 15, 90));
        assert_eq!(c.clips(80), Some(alloc::vec![(0, 80, 100, 100)]));
        // A rectangle overlapping the glass band merges into it.
        c.recompose(Region::new(40, 70, 50, 82));
        assert_eq!(c.clips(80), Some(alloc::vec![(0, 70, 100, 100)]));
        c.take_damage();
        c.recompose(Region::new(0, 0, 95, 90));
        assert_eq!(c.clips(100), None);
    }

    fn scene<'a>(wall: &'a Canvas, b: &'a Canvas, mask: &'a [u8], shadow: &'a [u8]) -> Scene<'a> {
        Scene { wallpaper: wall, windows: alloc::vec![WinLayer { body: b, mask, shadow,
            shadow_w: 38, margin: 4, hole: (4, 4, 34, 24), x: 20, y: 15 }], glass_from_y: 70 }
    }

    #[test]
    fn separate_clips_compose_like_a_full_pass() {
        let (w, h) = (120, 90);
        let mut wall = Canvas::new(w, h, 0);
        for (i, p) in wall.px.iter_mut().enumerate() { *p = (i as u32).wrapping_mul(2654435761); }
        let mut body = Canvas::new(30, 20, 0);
        for (i, p) in body.px.iter_mut().enumerate() { *p = 0x00FF_0000 | i as u32; }
        let mask = alloc::vec![255u8; 30 * 20];
        let shadow = alloc::vec![80u8; 38 * 28];
        let mut c = Compositor::new(w, h);
        c.compose(&scene(&wall, &body, &mask, &shadow), &mut |cv: &mut Canvas| cv.fill_rect(0, 75, w as i32, 15, 0x123456, 1.0));
        c.take_damage();
        body.px[3] = 0xFFFFFF;
        wall.px[5 * w + 100] = 7;
        c.recompose(Region::new(23, 15, 24, 16));
        c.recompose(Region::new(100, 5, 101, 6));
        assert_eq!(c.clips(70).map(|v| v.len()), Some(2));
        c.compose(&scene(&wall, &body, &mask, &shadow), &mut |cv: &mut Canvas| cv.fill_rect(0, 75, w as i32, 15, 0x123456, 1.0));
        let parts = c.under.px.clone();
        let mut full = Compositor::new(w, h);
        full.compose(&scene(&wall, &body, &mask, &shadow), &mut |cv: &mut Canvas| cv.fill_rect(0, 75, w as i32, 15, 0x123456, 1.0));
        assert_eq!(parts, full.under.px);
    }

    #[test]
    fn untracked_redraw_presents_everything() {
        let mut c = Compositor::new(50, 50);
        c.take_damage();
        let m = c.marks();
        c.settle(m, true);
        assert!(c.damage().is_full());
        c.take_damage();
        let m = c.marks();
        c.present(Region::new(1, 1, 3, 3));
        c.settle(m, true);
        assert!(!c.damage().is_full());
    }
}
